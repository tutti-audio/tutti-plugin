//! The editor windows on macOS: `NSWindow`s of the server's `NSApplication`, which is made for the
//! first of them as an accessory (no Dock icon, no menu bar), and, for the server inside the app,
//! `NSPanel`s of the app's `NSApplication`. [`Owner`] says which. What follows is of a server that
//! is a program of its own. One in the app takes no events, makes no application, watches no app
//! in front and changes none of the app's own windows: for a regular app, AppKit keeps a panel
//! above them while the app is in front and hides it while it is not. A panel is neither the app's
//! main window nor its last one.
//!
//! The server runs no `[NSApp run]`: it takes the application's events after each wait and sends
//! them on. While a user drags a window's edge or holds a menu open, AppKit runs the run loop
//! itself, in its event-tracking or modal mode, so a timer in those modes gives the server a turn
//! there. Sizes are in points, as `gui.h` and `iplugview.h` have them on macOS, so there is no
//! scale.
//!
//! A window floats above the windows at the normal level while the app is in front, and is ordered
//! out while it is not. [`floating::place`] decides which. The app is the process that started the
//! server. Which app comes in front is what `NSWorkspace` posts, which arrives while the main run
//! loop runs. A panel that does not activate its app is not used: the process of such a window stays
//! inactive, where a plugin's toolkit may close its menus.
//!
//! What the VST 3 SDK's sample host does is followed (`editorhost`, `mac/window.mm`): the size a
//! user drags to is asked of the plugin as it is dragged, the editor's parent is the content view,
//! and a new size keeps the window's top left.

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::{c_int, c_void};
use std::io;
use std::ptr::{self, NonNull};
use std::rc::Rc;

use tutti_plugin_wire::Parent;

use core_foundation_sys::base::{CFRelease, kCFAllocatorDefault};
use core_foundation_sys::dictionary::CFDictionaryRef;
use core_foundation_sys::runloop::{
    CFRunLoopAddTimer, CFRunLoopGetCurrent, CFRunLoopTimerCreate, CFRunLoopTimerRef,
};
use core_foundation_sys::string::CFStringRef;
use objc2::rc::{Retained, Weak};
#[cfg(feature = "in-app")]
use objc2::runtime::AnyObject;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass as _, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventTrackingRunLoopMode, NSFloatingWindowLevel,
    NSModalPanelRunLoopMode, NSNormalWindowLevel, NSRunningApplication, NSWindow, NSWindowDelegate,
    NSWindowLevel, NSWindowStyleMask, NSWorkspace, NSWorkspaceApplicationKey,
    NSWorkspaceDidActivateApplicationNotification,
};
#[cfg(feature = "in-app")]
use objc2_app_kit::{NSPanel, NSWindowDidResignKeyNotification};
#[cfg(feature = "in-app")]
use objc2_foundation::NSNotificationCenter;
use objc2_foundation::{
    MainThreadMarker, NSDate, NSDefaultRunLoopMode, NSNotification, NSObject, NSObjectProtocol,
    NSPoint, NSRect, NSSize, NSString,
};
use raw_window_handle::{
    AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
};
use tutti_plugin_host::EditorSize;
use tutti_plugin_host::keyboard_types::{Key, NamedKey};

use crate::os::floating::{self, Place, Process, SeenRegular};
use crate::os::macos::Descriptor;
use crate::os::{Event, WindowId, key_event, served};

/// How often, in seconds, the server gets a turn while AppKit runs the loop.
const TURN_EVERY: f64 = 0.01;
/// The most events taken at once, so that a flood does not keep the loop from its requests.
const MAX_WINDOW_EVENTS: usize = 100;
/// The largest side given to a window.
const SIDE: u32 = 32767;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    /// Null for a process with no window server: a daemon, a session over SSH.
    fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
}

thread_local! {
    static APP: OnceCell<Retained<NSApplication>> = const { OnceCell::new() };
    /// Hears which app comes in front. The notification center does not keep it.
    static FRONT: OnceCell<Retained<Front>> = const { OnceCell::new() };
    /// The server's windows that are open.
    static OURS: RefCell<Vec<Weak<KeyWindow>>> = const { RefCell::new(Vec::new()) };
    /// Where the windows were last put.
    static PLACE: Cell<Place> = const { Cell::new(Place::Ordinary) };
    /// The process that started the server, once read ([`app_id`]).
    static APP_ID: OnceCell<u32> = const { OnceCell::new() };
    /// Whether the system has ever called the app a regular one.
    static SEEN_REGULAR: Cell<SeenRegular> = const { Cell::new(SeenRegular::NOT_YET) };
    /// A plugin's own windows that were raised above the normal level.
    static RAISED: RefCell<Vec<Weak<NSWindow>>> = const { RefCell::new(Vec::new()) };
}

/// Whose process the windows are in.
#[derive(Clone)]
pub(crate) enum Owner {
    /// A server that is a program of its own, whose application the windows are.
    Server,
    /// The app: what happens to a window is queued for the connection that opened it.
    #[cfg(feature = "in-app")]
    App(Rc<crate::os::views::Happened>),
}

/// A number no other window or container of this thread has had.
pub(super) fn next_id() -> WindowId {
    thread_local! {
        static LAST: Cell<WindowId> = const { Cell::new(0) };
    }
    let id = LAST.get() + 1;
    LAST.set(id);
    id
}

/// Takes the application's events and sends them on; true when there was one. Nothing before the
/// first window.
pub(super) fn pump() -> bool {
    let Some(app) = APP.with(|app| app.get().cloned()) else {
        return false;
    };
    let past = NSDate::distantPast();
    let mut any = false;
    for _ in 0..MAX_WINDOW_EVENTS {
        // SAFETY: a mode AppKit defines.
        let mode = unsafe { NSDefaultRunLoopMode };
        let event = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&past),
            mode,
            true,
        );
        let Some(event) = event else { break };
        app.sendEvent(&event);
        any = true;
    }
    app.updateWindows();
    keep_others_above(&app);
    any
}

/// The application, made at the first window.
fn application() -> io::Result<(Retained<NSApplication>, MainThreadMarker)> {
    let no = || io::Error::other("no display: this process has no window server");
    let mtm = MainThreadMarker::new().ok_or_else(no)?;
    if let Some(app) = APP.with(|app| app.get().cloned()) {
        return Ok((app, mtm));
    }
    // SAFETY: no arguments; the dictionary is this caller's to release.
    let session = unsafe { CGSessionCopyCurrentDictionary() };
    if session.is_null() {
        return Err(no());
    }
    // SAFETY: not null, and released once.
    unsafe { CFRelease(session.cast()) };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    // Asked once here as well, so that one wrong answer as the first editor is shown has another.
    ask_regular();
    let front = Front::alloc(mtm).set_ivars(());
    // SAFETY: `NSObject`'s initialiser.
    let front: Retained<Front> = unsafe { msg_send![super(front), init] };
    // SAFETY: `appActivated:` takes the notification, and the observer is kept for as long as the
    // process. The name is one AppKit defines.
    unsafe {
        NSWorkspace::sharedWorkspace()
            .notificationCenter()
            .addObserver_selector_name_object(
                &front,
                sel!(appActivated:),
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
            );
    }
    FRONT.with(|kept| {
        let _ = kept.set(front);
    });
    // SAFETY: the callback needs no context. The timer lives as long as the process, which keeps its reference.
    let timer = unsafe {
        CFRunLoopTimerCreate(
            kCFAllocatorDefault,
            0.0,
            TURN_EVERY,
            0,
            0,
            turn,
            ptr::null_mut(),
        )
    };
    if timer.is_null() {
        return Err(io::Error::other("no timer for the windows"));
    }
    // SAFETY: modes AppKit defines.
    for mode in unsafe { [NSEventTrackingRunLoopMode, NSModalPanelRunLoopMode] } {
        let mode: *const NSString = mode;
        // SAFETY: a live timer, the thread's run loop, and an `NSString`, which is a `CFString`.
        unsafe { CFRunLoopAddTimer(CFRunLoopGetCurrent(), timer, mode as CFStringRef) };
    }
    APP.with(|kept| {
        let _ = kept.set(app.clone());
    });
    Ok((app, mtm))
}

extern "C" fn turn(_: CFRunLoopTimerRef, _: *mut c_void) {
    served::turn();
    if let Some(app) = APP.with(|app| app.get().cloned()) {
        keep_others_above(&app);
    }
}

define_class!(
    // SAFETY: `NSObject` asks nothing of a subclass, and there is no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct Front;

    // SAFETY: the protocol of `NSObject`, which the superclass gives.
    unsafe impl NSObjectProtocol for Front {}

    impl Front {
        #[unsafe(method(appActivated:))]
        fn app_activated(&self, notification: &NSNotification) {
            // The app of the notification: `frontmostApplication` may still name the one before.
            let activated = notification.userInfo().and_then(|info| {
                // SAFETY: a key AppKit defines.
                let key = unsafe { NSWorkspaceApplicationKey };
                info.objectForKey(key)?.downcast::<NSRunningApplication>().ok()
            });
            let front = match activated {
                Some(activated) => process(&activated),
                None => front(),
            };
            if let Some(app) = APP.with(|app| app.get().cloned()) {
                follow(&app, place_by(front));
            }
        }
    }
);

/// The process of `app`, when it has one.
fn process(app: &NSRunningApplication) -> Option<Process> {
    let id = u32::try_from(app.processIdentifier()).ok()?;
    Some(Process {
        id,
        parent: parent_of(id),
    })
}

/// The process in front.
fn front() -> Option<Process> {
    process(&*NSWorkspace::sharedWorkspace().frontmostApplication()?)
}

/// The process that started the process `id`.
fn parent_of(id: u32) -> Option<u32> {
    let id = c_int::try_from(id).ok()?;
    // SAFETY: a plain C struct, for which zeroes are a value.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = c_int::try_from(size_of::<libc::proc_bsdinfo>()).ok()?;
    // SAFETY: `info` has room for the `size` bytes passed.
    let read =
        unsafe { libc::proc_pidinfo(id, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    (read == size).then_some(info.pbi_ppid)
}

/// The process that started the server, which is the app. Read once, as the server starts. When the
/// app dies the server becomes a child of `launchd`: asked then, it would pass for the app, and so
/// would every process `launchd` started, so that the editor floated over them.
fn app_id() -> u32 {
    APP_ID.with(|id| *id.get_or_init(std::os::unix::process::parent_id))
}

/// Asks the system whether the app is a regular one now, `None` when it gives no app, and records
/// the answer.
fn ask_regular() -> (Option<bool>, SeenRegular) {
    let is_regular = libc::pid_t::try_from(app_id())
        .ok()
        .and_then(NSRunningApplication::runningApplicationWithProcessIdentifier)
        .map(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular);
    let seen = SEEN_REGULAR.get().record(is_regular);
    SEEN_REGULAR.set(seen);
    (is_regular, seen)
}

/// Where the windows go while `front` is in front. Only an ordinary app, with a Dock icon, is one a
/// user can always bring in front: a command-line program is none, and an accessory app may have no
/// window of its own to click.
fn place_by(front: Option<Process>) -> Place {
    let (is_regular, seen) = ask_regular();
    floating::place(app_id(), std::process::id(), is_regular, seen, front)
}

/// The server's windows that are open.
fn ours() -> Vec<Retained<KeyWindow>> {
    OURS.with_borrow_mut(|windows| {
        windows.retain(|window| window.load().is_some());
        windows.iter().filter_map(Weak::load).collect()
    })
}

/// Puts every window at `place`.
fn follow(app: &NSApplication, place: Place) {
    PLACE.set(place);
    served::without(|| {
        for window in ours() {
            put(&window, place);
        }
    });
    keep_others_above(app);
}

/// Puts one window at `place`. One not asked to be shown yet is left alone, and so is a minimised
/// one, which is not visible.
fn put(window: &KeyWindow, place: Place) {
    let state = window.ivars();
    if !state.is_shown.get() {
        return;
    }
    match place {
        Place::Floating => set_level(window, NSFloatingWindowLevel),
        Place::Ordinary => set_level(window, NSNormalWindowLevel),
        Place::Hidden => {
            if window.isVisible() {
                state.is_held_back.set(true);
                window.orderOut(None);
            }
            return;
        }
    }
    if state.is_held_back.replace(false) {
        window.orderFrontRegardless();
    }
}

fn set_level(window: &NSWindow, level: NSWindowLevel) {
    if window.level() != level {
        window.setLevel(level);
    }
}

/// A plugin's own windows at the normal level, a dialog or a list it draws itself, would be behind
/// a floating editor: they float too while one of ours does, and go back after, behind the other
/// app's when ours are hidden. They are not ordered out with ours: nothing says when a plugin
/// dismisses a window that is already out, which would then come back with them.
fn keep_others_above(app: &NSApplication) {
    let place = PLACE.get();
    let floats = place == Place::Floating && ours().iter().any(|window| window.isVisible());
    if !floats && RAISED.with_borrow(Vec::is_empty) {
        return;
    }
    served::without(|| {
        if floats {
            let windows = app.windows();
            for index in 0..windows.count() {
                let window = windows.objectAtIndex(index);
                if window.downcast_ref::<KeyWindow>().is_none()
                    && window.isVisible()
                    && window.level() == NSNormalWindowLevel
                {
                    window.setLevel(NSFloatingWindowLevel);
                    window.orderFrontRegardless();
                    remember_raised(&window);
                }
            }
            return;
        }
        for window in RAISED.take().iter().filter_map(Weak::load) {
            let is_floating = window.level() == NSFloatingWindowLevel;
            let lowering = floating::lower(place, is_floating, window.isVisible());
            if lowering.sets_level {
                window.setLevel(NSNormalWindowLevel);
            }
            if lowering.orders_back {
                window.orderBack(None);
            }
        }
    });
}

/// Keeps `window` to be put back, once, without keeping it open.
fn remember_raised(window: &Retained<NSWindow>) {
    RAISED.with_borrow_mut(|raised| {
        let is_kept = raised
            .iter()
            .filter_map(Weak::load)
            .any(|other| ptr::eq(&*other, &**window));
        if !is_kept {
            raised.push(Weak::from_retained(window));
        }
    });
}

struct State {
    id: WindowId,
    owner: Owner,
    /// The size of the content view the server last gave or was last told.
    size: Cell<(u32, u32)>,
    /// The server is changing the window, whose sizes on the way are nobody's news.
    own: Cell<bool>,
    /// It has been asked to be shown, and so is where its user may have left it.
    is_shown: Cell<bool>,
    /// It is off the screen because the app is not in front.
    is_held_back: Cell<bool>,
    /// For a panel, the window of the app's that gave up the keyboard last.
    #[cfg(feature = "in-app")]
    had_keyboard: RefCell<Option<Weak<NSWindow>>>,
}

impl State {
    /// Says that `event` happened to the window; true for a key the plugin took.
    fn tell(&self, event: Event) -> bool {
        match &self.owner {
            Owner::Server => served::deliver(self.id, event),
            #[cfg(feature = "in-app")]
            Owner::App(happened) => {
                happened.tell(self.id, event);
                false
            }
        }
    }
}

define_class!(
    // SAFETY: `NSObject` asks nothing of a subclass, and there is no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Rc<State>]
    struct Delegate;

    // SAFETY: the protocol of `NSObject`, which the superclass gives.
    unsafe impl NSObjectProtocol for Delegate {}

    // Not of a protocol: objc2 looks in a protocol's `impl` for the protocol's methods alone.
    impl Delegate {
        /// Any window of the app's has given up the keyboard, which is how a panel knows where
        /// it was before it came to it.
        #[cfg(feature = "in-app")]
        #[unsafe(method(anyResignedKey:))]
        fn any_resigned_key(&self, notification: &NSNotification) {
            let window = notification.object().and_then(|o| o.downcast::<NSWindow>().ok());
            let Some(window) = window else { return };
            // The delegate is this panel's: its own window is not where the keyboard was.
            let is_own = window
                .delegate()
                .is_some_and(|other| ptr::addr_eq(Retained::as_ptr(&other), self));
            let had = &self.ivars().had_keyboard;
            let before = had.take();
            *had.borrow_mut() =
                floating::had_keyboard(before, Weak::from_retained(&window), is_own);
        }
    }

    // SAFETY: the methods have the protocol's signatures.
    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, _: &NSWindow) -> bool {
            self.ivars().tell(Event::Close);
            false
        }

        /// The app may close a window of its process without asking it first.
        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _: &NSNotification) {
            if !matches!(self.ivars().owner, Owner::Server) {
                self.ivars().tell(Event::Close);
            }
        }

        #[unsafe(method(windowWillResize:toSize:))]
        fn will_resize(&self, window: &NSWindow, frame: NSSize) -> NSSize {
            // In the app an Audio Unit's view that resizes takes any size, and no other is asked.
            if !matches!(self.ivars().owner, Owner::Server) {
                return frame;
            }
            let asked = window.contentRectForFrameRect(NSRect::new(NSPoint::ZERO, frame));
            let asked = editor_size(asked.size);
            match served::sizing(self.ivars().id, asked) {
                Some(size) if size != asked => {
                    window
                        .frameRectForContentRect(NSRect::new(NSPoint::ZERO, points(size)))
                        .size
                }
                _ => frame,
            }
        }

        #[unsafe(method(windowDidResize:))]
        fn did_resize(&self, notification: &NSNotification) {
            let window = notification.object().and_then(|o| o.downcast::<NSWindow>().ok());
            let Some(view) = window.and_then(|window| window.contentView()) else {
                return;
            };
            let size = editor_size(view.frame().size);
            let state = self.ivars();
            if state.own.get() {
                return;
            }
            if state.size.replace((size.width, size.height)) != (size.width, size.height) {
                state.tell(Event::Resized(size));
            }
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn did_become_key(&self, _: &NSNotification) {
            self.ivars().tell(Event::Focus(true));
        }

        #[unsafe(method(windowDidResignKey:))]
        fn did_resign_key(&self, _: &NSNotification) {
            self.ivars().tell(Event::Focus(false));
        }
    }
);

define_class!(
    // SAFETY: `NSWindow` may be subclassed, its key methods overridden, and there is no `Drop`.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Rc<State>]
    struct KeyWindow;

    /// The keys no view in the window took.
    impl KeyWindow {
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if !deliver_key(self.ivars().id, event, true) {
                // SAFETY: the superclass's method, with its argument.
                let () = unsafe { msg_send![super(self), keyDown: event] };
            }
        }

        #[unsafe(method(keyUp:))]
        fn key_up(&self, event: &NSEvent) {
            if !deliver_key(self.ivars().id, event, false) {
                // SAFETY: the superclass's method, with its argument.
                let () = unsafe { msg_send![super(self), keyUp: event] };
            }
        }
    }
);

#[cfg(feature = "in-app")]
define_class!(
    // SAFETY: `NSPanel` may be subclassed, these methods overridden, and there is no `Drop`.
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "TuttiPluginEditorPanel"]
    /// A window of the server inside the app. A panel is not counted as the app's last window,
    /// and closing one asks nothing of `applicationShouldTerminateAfterLastWindowClosed`.
    struct AppPanel;

    impl AppPanel {
        /// What the app's menus and dialogs act on stays its own window.
        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }

        /// A panel closes on Escape, which is the plugin's key as in any editor's window.
        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _: Option<&AnyObject>) {}
    }
);

fn editor_size(size: NSSize) -> EditorSize {
    // A float's cast saturates, and takes NaN as 0.
    EditorSize::new(size.width.round() as u32, size.height.round() as u32)
}

fn points(size: EditorSize) -> NSSize {
    NSSize::new(size.width.into(), size.height.into())
}

/// Tells the server of a key; true when the plugin took it.
fn deliver_key(window: WindowId, event: &NSEvent, down: bool) -> bool {
    let flags = event.modifierFlags();
    let modifiers = [
        NSEventModifierFlags::Shift,
        NSEventModifierFlags::Control,
        NSEventModifierFlags::Option,
        NSEventModifierFlags::Command,
    ]
    .map(|flag| flags.contains(flag));
    let numpad = flags.contains(NSEventModifierFlags::NumericPad);
    let typed = event
        .charactersIgnoringModifiers()
        .map(|typed| typed.to_string());
    let Some(key) = name(event.keyCode(), typed) else {
        return false;
    };
    // The arrows say they are on the number pad.
    let numpad = numpad && matches!(key, Key::Character(_));
    served::deliver(window, Event::Key(key_event(key, down, modifiers, numpad)))
}

/// The name of the key with the virtual code `code`, which types `typed`.
fn name(code: u16, typed: Option<String>) -> Option<Key> {
    use NamedKey as N;
    let named = match code {
        0x24 | 0x4c => N::Enter,
        0x30 => N::Tab,
        0x33 => N::Backspace,
        0x35 => N::Escape,
        0x73 => N::Home,
        0x74 => N::PageUp,
        0x75 => N::Delete,
        0x77 => N::End,
        0x79 => N::PageDown,
        0x7b => N::ArrowLeft,
        0x7c => N::ArrowRight,
        0x7d => N::ArrowDown,
        0x7e => N::ArrowUp,
        0x7a => N::F1,
        0x78 => N::F2,
        0x63 => N::F3,
        0x76 => N::F4,
        0x60 => N::F5,
        0x61 => N::F6,
        0x62 => N::F7,
        0x64 => N::F8,
        0x65 => N::F9,
        0x6d => N::F10,
        0x67 => N::F11,
        0x6f => N::F12,
        _ => {
            let typed = typed.filter(|t| !t.is_empty() && !t.chars().any(char::is_control))?;
            return Some(Key::Character(typed));
        }
    };
    Some(Key::Named(named))
}

/// macOS has no connection of the server's to watch: the run loop has it.
pub(crate) struct Windows(Owner);

pub(crate) struct Window {
    window: Retained<NSWindow>,
    /// The window's delegate, which it does not keep itself.
    _delegate: Retained<Delegate>,
    state: Rc<State>,
    resizable: Cell<bool>,
}

const STYLE: NSWindowStyleMask = NSWindowStyleMask::Titled
    .union(NSWindowStyleMask::Closable)
    .union(NSWindowStyleMask::Miniaturizable);

impl Windows {
    pub(crate) fn of_server_program() -> Windows {
        // While the app is surely still the parent.
        app_id();
        Windows(Owner::Server)
    }

    /// The windows of one connection of the server inside the app.
    #[cfg(feature = "in-app")]
    pub(crate) fn of_app(happened: Rc<crate::os::views::Happened>) -> Windows {
        Windows(Owner::App(happened))
    }

    /// AppKit puts no window of one process into a window of another's.
    pub(crate) fn create_inside(&mut self, _: Parent) -> io::Result<Window> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "macOS has no editor inside another app's window; `open_window` shows it in a window of the server's",
        ))
    }

    pub(crate) fn create(&mut self, title: &str) -> io::Result<Window> {
        let mtm = match &self.0 {
            Owner::Server => application()?.1,
            #[cfg(feature = "in-app")]
            Owner::App(_) => the_apps()?.1,
        };
        let id = next_id();
        let state = Rc::new(State {
            id,
            owner: self.0.clone(),
            size: Cell::new((1, 1)),
            own: Cell::new(false),
            is_shown: Cell::new(false),
            is_held_back: Cell::new(false),
            #[cfg(feature = "in-app")]
            had_keyboard: RefCell::new(None),
        });
        let rect = NSRect::new(NSPoint::ZERO, NSSize::new(1.0, 1.0));
        let window: Retained<NSWindow> = match &self.0 {
            Owner::Server => {
                let window = KeyWindow::alloc(mtm).set_ivars(Rc::clone(&state));
                // SAFETY: `NSWindow`'s designated initialiser, with its argument types.
                let window: Retained<KeyWindow> = served::without(|| unsafe {
                    msg_send![
                        super(window),
                        initWithContentRect: rect,
                        styleMask: STYLE,
                        backing: NSBackingStoreType::Buffered,
                        defer: false
                    ]
                });
                OURS.with_borrow_mut(|windows| windows.push(Weak::from_retained(&window)));
                Retained::into_super(window)
            }
            #[cfg(feature = "in-app")]
            Owner::App(_) => {
                let panel = AppPanel::alloc(mtm).set_ivars(());
                // SAFETY: `NSWindow`'s designated initialiser, which a panel has, with its
                // argument types.
                let panel: Retained<AppPanel> = unsafe {
                    msg_send![
                        super(panel),
                        initWithContentRect: rect,
                        styleMask: STYLE,
                        backing: NSBackingStoreType::Buffered,
                        defer: false
                    ]
                };
                // It is not one of the app's windows, which its Windows menu lists.
                panel.setExcludedFromWindowsMenu(true);
                Retained::into_super(Retained::into_super(panel))
            }
        };
        let delegate = Delegate::alloc(mtm).set_ivars(Rc::clone(&state));
        // SAFETY: `NSObject`'s initialiser.
        let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
        // SAFETY: the `Window` keeps the reference, so closing must not release one.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(title));
        window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        #[cfg(feature = "in-app")]
        if matches!(self.0, Owner::App(_)) {
            // The server alone sizes the unit's view, as in a container: a content view that
            // grows would grow the unit's view with it, beyond the size it was given.
            if let Some(view) = window.contentView() {
                view.setAutoresizesSubviews(false);
            }
            // SAFETY: `anyResignedKey:` takes the notification, and the `Window`'s drop removes
            // the observer. The name is one AppKit defines.
            unsafe {
                NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                    &delegate,
                    sel!(anyResignedKey:),
                    Some(NSWindowDidResignKeyNotification),
                    None,
                );
            }
        }
        Ok(Window {
            window,
            _delegate: delegate,
            state,
            resizable: Cell::new(false),
        })
    }

    pub(crate) fn poll(&mut self) -> Option<(WindowId, Event)> {
        served::queued()
    }

    /// A window passes a key on itself.
    pub(crate) fn unhandled(&mut self, _: WindowId) {}

    /// Nothing: the windows' events come to the thread itself.
    pub(crate) fn watch<K>(&self, _: K, _: &mut Vec<(K, Descriptor)>) {}
}

impl Window {
    pub(crate) fn id(&self) -> WindowId {
        self.state.id
    }

    /// Whether it is in the app's process, where what is in it shows nothing once its unit's
    /// process has ended.
    pub(crate) fn is_in_app(&self) -> bool {
        !matches!(self.state.owner, Owner::Server)
    }

    /// Whether it was closed, and [`Views::poll`](crate::os::views::Views::poll) has yet to say
    /// so. A server of its own is told at once.
    pub(crate) fn is_closing(&self) -> bool {
        match &self.state.owner {
            Owner::Server => false,
            #[cfg(feature = "in-app")]
            Owner::App(happened) => happened.is_closing(self.state.id),
        }
    }

    /// Before the editor in it is closed. In the app this gives the keyboard back to the window
    /// that had it, and keeps the unit's view past this turn.
    pub(crate) fn begin_close(&self) {
        #[cfg(feature = "in-app")]
        if self.is_in_app() {
            let before = self
                .state
                .had_keyboard
                .borrow()
                .as_ref()
                .and_then(Weak::load);
            if let Some(next) = floating::next_key(self.window.isKeyWindow(), before, |window| {
                window.isVisible() && window.canBecomeKeyWindow()
            }) {
                next.makeKeyWindow();
            }
            if let Some(view) = self.window.contentView() {
                crate::os::views::keep_past_turn(&view);
            }
        }
    }

    /// Every window here is the server's own.
    pub(crate) fn inside(&self) -> bool {
        false
    }

    pub(crate) fn within<R>(&self, call: impl FnOnce() -> R) -> R {
        call()
    }

    /// macOS sizes are logical: a plugin is given no scale but 1.
    pub(crate) fn scale(&self) -> f64 {
        1.0
    }

    /// Gives the content view `size`, keeping the window's top left; false for a size no window
    /// has.
    pub(crate) fn resize(&self, size: EditorSize) -> bool {
        let sides = 1..=SIDE;
        if !sides.contains(&size.width) || !sides.contains(&size.height) {
            return false;
        }
        self.state.size.set((size.width, size.height));
        self.state.own.set(true);
        served::without(|| {
            let old = self.window.frame();
            let mut frame = self
                .window
                .frameRectForContentRect(NSRect::new(old.origin, points(size)));
            frame.origin.y = old.origin.y + old.size.height - frame.size.height;
            self.window.setFrame_display(frame, true);
        });
        self.state.own.set(false);
        true
    }

    /// Asks for `size` in answer to a size the window was given.
    pub(crate) fn correct_size(&self, _outside: EditorSize, size: EditorSize) {
        self.resize(size);
    }

    pub(crate) fn resizable(&self) -> bool {
        self.resizable.get()
    }

    pub(crate) fn set_resizable(&self, resizable: bool) {
        self.resizable.set(resizable);
        let style = if resizable {
            STYLE.union(NSWindowStyleMask::Resizable)
        } else {
            STYLE
        };
        self.state.own.set(true);
        served::without(|| self.window.setStyleMask(style));
        self.state.own.set(false);
        // Another frame around the same window may leave another content view.
        let (width, height) = self.state.size.get();
        self.resize(EditorSize::new(width, height));
    }

    /// Orders the window in front and asks to be the active application. The first time, it centres
    /// the window, which has its size by then. From macOS 14 the OS decides whether a helper
    /// process is activated; the window is in front either way, and takes the keyboard once its
    /// user clicks it.
    ///
    /// While the app is not in front, neither is done: the window is held back until it is.
    ///
    /// In the app nothing is activated, and no application's policy is changed: see
    /// [`show_in_app`](Window::show_in_app).
    pub(crate) fn show(&self) {
        #[cfg(feature = "in-app")]
        if self.is_in_app() {
            self.show_in_app();
            return;
        }
        let Ok((app, _)) = application() else { return };
        let place = place_by(front());
        let state = &self.state;
        served::without(|| {
            if !state.is_shown.replace(true) {
                self.window.center();
            }
            if place == Place::Hidden {
                if !self.window.isVisible() && !self.window.isMiniaturized() {
                    state.is_held_back.set(true);
                }
                return;
            }
            state.is_held_back.set(false);
            if place == Place::Floating {
                set_level(&self.window, NSFloatingWindowLevel);
            }
            // `activate` is macOS 14's; this works there and before it.
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
            self.window.makeKeyAndOrderFront(None);
            self.window.orderFrontRegardless();
        });
        follow(&app, place);
    }

    /// Orders the panel in front and gives it the keyboard, as far as the app has it. The panel
    /// of an app with an icon in the Dock floats, and hides while the app is not in front: any
    /// other app's is an ordinary one, as the window of such an app's spawned server is.
    #[cfg(feature = "in-app")]
    fn show_in_app(&self) {
        let Ok((app, _)) = the_apps() else { return };
        let floats = app.activationPolicy() == NSApplicationActivationPolicy::Regular;
        self.window.setHidesOnDeactivate(floats);
        set_level(
            &self.window,
            if floats {
                NSFloatingWindowLevel
            } else {
                NSNormalWindowLevel
            },
        );
        if !self.state.is_shown.replace(true) {
            self.window.center();
        }
        self.window.makeKeyAndOrderFront(None);
    }
}

/// The app's application. The server makes none: the first to ask for the shared one decides its
/// class.
#[cfg(feature = "in-app")]
fn the_apps() -> io::Result<(Retained<NSApplication>, MainThreadMarker)> {
    let no = || io::Error::other("the program has no NSApplication yet");
    let mtm = MainThreadMarker::new().ok_or_else(no)?;
    let app = application_there_is(mtm).ok_or_else(no)?;
    Ok((app, mtm))
}

/// The app's application, if it has made one: looked at without making one.
#[cfg(feature = "in-app")]
pub(super) fn application_there_is(_: MainThreadMarker) -> Option<Retained<NSApplication>> {
    unsafe extern "C" {
        /// `NSApp`, looked at without making an application.
        #[link_name = "NSApp"]
        static mut APPLICATION: *mut NSApplication;
    }
    // SAFETY: AppKit's global, nil until the application is made, which the main thread does;
    // this is that thread. The application lives as long as the process.
    unsafe { Retained::retain((&raw const APPLICATION).read()) }
}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let view = self.window.contentView().ok_or(HandleError::Unavailable)?;
        let raw = RawWindowHandle::AppKit(AppKitWindowHandle::new(NonNull::from(&*view).cast()));
        // SAFETY: the window keeps its content view, and exists for as long as `self` does, which the handle borrows.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        #[cfg(feature = "in-app")]
        if self.is_in_app() {
            // SAFETY: the delegate that was added.
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(&self._delegate) };
        }
        served::without(|| {
            self.window.setDelegate(None);
            self.window.orderOut(None);
            self.window.close();
        });
        OURS.with_borrow_mut(|windows| {
            windows.retain(|window| window.load().is_some_and(|w| w.ivars().id != self.state.id));
        });
    }
}
