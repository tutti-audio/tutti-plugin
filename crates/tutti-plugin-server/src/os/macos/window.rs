//! The editor windows on macOS: `NSWindow`s of the server's `NSApplication`, which is made for the
//! first of them as an accessory (no Dock icon, no menu bar).
//!
//! The server runs no `[NSApp run]`: it takes the application's events after each wait and sends
//! them on. While a user drags a window's edge or holds a menu open, AppKit runs the run loop
//! itself, in its event-tracking or modal mode, so a timer in those modes gives the server a turn
//! there. Sizes are in points, as `gui.h` and `iplugview.h` have them on macOS, so there is no
//! scale.
//!
//! A window floats above the windows at the normal level while the app is in front, and is ordered
//! out while it is not. [`floating::place`] decides which. The app is the process that started the
//! server. `NSWorkspace` posts which app comes in front, and says when the apps that run change,
//! an ended one among them: both arrive while the main run loop runs. Neither says that what is in
//! front now is what it said last, and for a moment the system may not say at all, so after each the
//! server looks once more ([`LOOK_AFTER`]), and again while it is not told. A panel that does not activate its app is not used: the process of such a window stays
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
use core_foundation_sys::date::CFAbsoluteTimeGetCurrent;
use core_foundation_sys::dictionary::CFDictionaryRef;
use core_foundation_sys::runloop::{
    CFRunLoopAddTimer, CFRunLoopGetCurrent, CFRunLoopTimerContext, CFRunLoopTimerCreate,
    CFRunLoopTimerRef, CFRunLoopTimerSetNextFireDate, kCFRunLoopCommonModes,
};
use core_foundation_sys::string::CFStringRef;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass as _, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDidBecomeActiveNotification,
    NSApplicationDidResignActiveNotification, NSBackingStoreType, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventTrackingRunLoopMode, NSFloatingWindowLevel,
    NSModalPanelRunLoopMode, NSNormalWindowLevel, NSRunningApplication, NSWindow, NSWindowDelegate,
    NSWindowLevel, NSWindowStyleMask, NSWorkspace, NSWorkspaceApplicationKey,
    NSWorkspaceDidActivateApplicationNotification,
};
use objc2_foundation::{
    MainThreadMarker, NSDate, NSDefaultRunLoopMode, NSDictionary, NSNotification,
    NSNotificationCenter, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use raw_window_handle::{
    AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
};
use tutti_plugin_host::EditorSize;
use tutti_plugin_host::keyboard_types::{Key, NamedKey};

use crate::os::floating::{self, Place, Process};
use crate::os::macos::Descriptor;
use crate::os::{Event, WindowId, key_event, served};

/// How often, in seconds, the server gets a turn while AppKit runs the loop.
const TURN_EVERY: f64 = 0.01;
/// After a change, how long in seconds until the server looks at what is in front, each time from
/// the one before. It goes on past the first only while the system does not say.
const LOOK_AFTER: [f64; 4] = [0.5, 1.0, 2.0, 4.0];
/// A time that never comes, in seconds from now.
const NEVER: f64 = 1e10;
/// The most events taken at once, so that a flood does not keep the loop from its requests.
const MAX_WINDOW_EVENTS: usize = 100;
/// The largest side given to a window.
const SIDE: u32 = 32767;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    /// Null for a process with no window server: a daemon, a session over SSH.
    fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *mut AnyObject;
}

thread_local! {
    static APP: OnceCell<Retained<NSApplication>> = const { OnceCell::new() };
    /// The timer of the next look at what is in front, null before the first window.
    static LOOK: Cell<CFRunLoopTimerRef> = const { Cell::new(ptr::null_mut()) };
    /// How many looks have been made since the last change.
    static LOOKED: Cell<usize> = const { Cell::new(0) };
    /// Hears which app comes in front. The notification center does not keep it.
    static FRONT: OnceCell<Retained<Front>> = const { OnceCell::new() };
    /// The server's windows that are open.
    static OURS: RefCell<Vec<Weak<KeyWindow>>> = const { RefCell::new(Vec::new()) };
    /// Where the windows were last put.
    static PLACE: Cell<Place> = const { Cell::new(Place::Ordinary) };
    /// A plugin's own windows that were raised above the normal level.
    static RAISED: RefCell<Vec<Weak<NSWindow>>> = const { RefCell::new(Vec::new()) };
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
    // SAFETY: `Front` has the method of key-value observing, and is kept for as long as the process,
    // as the shared workspace is. No option and no context is a value.
    unsafe {
        let _: () = msg_send![
            &*NSWorkspace::sharedWorkspace(),
            addObserver: &*front,
            forKeyPath: &*NSString::from_str("runningApplications"),
            options: 0_usize,
            context: ptr::null_mut::<c_void>()
        ];
    }
    // SAFETY: names AppKit defines.
    let names = unsafe {
        [
            (
                sel!(probeResigned:),
                NSApplicationDidResignActiveNotification,
            ),
            (sel!(probeBecame:), NSApplicationDidBecomeActiveNotification),
        ]
    };
    for (selector, name) in names {
        // SAFETY: `Front` has both methods, and is kept for as long as the process.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                &front,
                selector,
                Some(name),
                None,
            );
        }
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
    // SAFETY: as above; its interval is so long that it fires when it is set to, and stays valid.
    let look = unsafe {
        CFRunLoopTimerCreate(
            kCFAllocatorDefault,
            CFAbsoluteTimeGetCurrent() + NEVER,
            NEVER,
            0,
            0,
            look,
            ptr::null_mut(),
        )
    };
    if look.is_null() {
        return Err(io::Error::other("no timer for the windows"));
    }
    // SAFETY: a live timer, the thread's run loop and the modes CoreFoundation defines as common.
    unsafe { CFRunLoopAddTimer(CFRunLoopGetCurrent(), look, kCFRunLoopCommonModes) };
    LOOK.set(look);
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

extern "C" fn look(_: CFRunLoopTimerRef, _: *mut c_void) {
    let looked = LOOKED.get();
    LOOKED.set(looked + 1);
    let Some(app) = APP.with(|app| app.get().cloned()) else {
        return;
    };
    probe_windows("before look");
    match place_by(front()) {
        Some(place) => follow(&app, place),
        None => look_after(looked + 1),
    }
}

/// Sets the look that follows `looked` of them, if one does. With no window open there is nothing
/// to place: one that opens looks for itself.
fn look_after(looked: usize) {
    let timer = LOOK.get();
    let Some(&seconds) = LOOK_AFTER.get(looked) else {
        return;
    };
    if timer.is_null() || ours().is_empty() {
        return;
    }
    // SAFETY: never released once set.
    unsafe { CFRunLoopTimerSetNextFireDate(timer, CFAbsoluteTimeGetCurrent() + seconds) };
}

/// What may be in front has changed, and `front` is in front as far as is known now. With nothing
/// known the windows stay where they are. Either way the server looks again.
fn changed(front: Option<Process>) {
    let Some(app) = APP.with(|app| app.get().cloned()) else {
        return;
    };
    if let Some(place) = place_by(front) {
        follow(&app, place);
    }
    LOOKED.set(0);
    look_after(0);
}

define_class!(
    // SAFETY: `NSObject` asks nothing of a subclass, and there is no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct Front;

    // SAFETY: the protocol of `NSObject`, which the superclass gives.
    unsafe impl NSObjectProtocol for Front {}

    impl Front {
        #[unsafe(method(probeResigned:))]
        fn probe_resigned(&self, _: &NSNotification) {
            probe_event("did resign active");
        }

        #[unsafe(method(probeBecame:))]
        fn probe_became(&self, _: &NSNotification) {
            probe_event("did become active");
        }

        #[unsafe(method(appActivated:))]
        fn app_activated(&self, notification: &NSNotification) {
            // The app of the notification: `frontmostApplication` may still name the one before.
            let activated = notification.userInfo().and_then(|info| {
                // SAFETY: a key AppKit defines.
                let key = unsafe { NSWorkspaceApplicationKey };
                info.objectForKey(key)?.downcast::<NSRunningApplication>().ok()
            });
            let pid = activated.as_ref().map(|app| app.processIdentifier());
            probe_windows(&format!("before activated {pid:?}"));
            changed(match activated {
                Some(activated) => process(&activated),
                None => front(),
            });
            probe_event(&format!("activated {pid:?}"));
        }

        /// The apps that run have changed. One without a Dock icon that ends posts no
        /// notification, and may have been in front.
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn apps_changed(
            &self,
            _: Option<&NSString>,
            _: Option<&AnyObject>,
            _: Option<&NSDictionary>,
            _: *mut c_void,
        ) {
            changed(front());
            probe_event("apps changed");
        }
    }
);

// PROBE, not for a pull request: what the server's windows are, as AppKit and as the window server
// have them.

fn probe_at() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |at| at.as_millis() % 1_000_000)
}

/// The window server's number under `key` in `window`'s entry.
fn probe_number(window: &AnyObject, key: &str) -> Option<i64> {
    let key = NSString::from_str(key);
    // SAFETY: a dictionary of the list, whose values under these keys are numbers.
    unsafe {
        let value: Option<Retained<AnyObject>> = msg_send![window, objectForKey: &*key];
        value.map(|value| msg_send![&*value, longLongValue])
    }
}

/// The window server's level of the window numbered `number`, and whether it has it on the screen.
fn probe_server(number: isize) -> (Option<i64>, Option<i64>) {
    // SAFETY: every window, and an array that is this caller's to release.
    let list = unsafe { Retained::from_raw(CGWindowListCopyWindowInfo(0, 0)) };
    let Some(list) = list else {
        return (None, None);
    };
    // SAFETY: an array's own methods.
    let count: usize = unsafe { msg_send![&*list, count] };
    for index in 0..count {
        // SAFETY: an index inside the array.
        let window: Retained<AnyObject> = unsafe { msg_send![&*list, objectAtIndex: index] };
        if probe_number(&window, "kCGWindowNumber") == i64::try_from(number).ok() {
            return (
                probe_number(&window, "kCGWindowLayer"),
                probe_number(&window, "kCGWindowIsOnscreen"),
            );
        }
    }
    (None, None)
}

/// A line for each of the server's windows.
fn probe_windows(what: &str) {
    let Some(app) = APP.with(|app| app.get().cloned()) else {
        return;
    };
    for window in ours() {
        let (layer, on_screen) = probe_server(window.windowNumber());
        eprintln!(
            "probe {} server {} {what}: window {} level {} layer {layer:?} onscreen {on_screen:?} visible {} key {} active-space {} app-active {} app-hidden {} place {:?} front() {:?}",
            probe_at(),
            std::process::id(),
            window.windowNumber(),
            window.level(),
            window.isVisible(),
            window.isKeyWindow(),
            window.isOnActiveSpace(),
            app.isActive(),
            app.isHidden(),
            PLACE.get(),
            NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .map(|app| app.processIdentifier()),
        );
    }
}

extern "C" fn probe_due(_: CFRunLoopTimerRef, info: *mut c_void) {
    // SAFETY: the text `probe_event` leaked for this one timer, which fires once.
    let what = unsafe { &*info.cast::<String>() };
    probe_windows(what);
}

/// Says what the windows are now, and again after a while.
fn probe_event(what: &str) {
    probe_windows(what);
    for after in [0.1, 0.5, 1.0, 2.0, 5.0] {
        let mut context = CFRunLoopTimerContext {
            version: 0,
            info: Box::into_raw(Box::new(format!("{what} +{after}"))).cast(),
            retain: None,
            release: None,
            copyDescription: None,
        };
        // SAFETY: the context is copied and its text is never freed; the loop keeps the timer.
        unsafe {
            let timer = CFRunLoopTimerCreate(
                kCFAllocatorDefault,
                CFAbsoluteTimeGetCurrent() + after,
                0.0,
                0,
                0,
                probe_due,
                &mut context,
            );
            CFRunLoopAddTimer(CFRunLoopGetCurrent(), timer, kCFRunLoopCommonModes);
            CFRelease(timer.cast());
        }
    }
}

/// The process of `app`, when it has one and has not ended.
fn process(app: &NSRunningApplication) -> Option<Process> {
    if app.isTerminated() {
        return None;
    }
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

/// Where the windows go while `front` is in front, when the system says enough to tell. Only an
/// ordinary app, with a Dock icon, is one a user can always bring in front: a command-line program
/// is none, and an accessory app may have no window of its own to click. The system has no app to
/// give for a command-line program, whose windows so stay as they are made, ordinary.
fn place_by(front: Option<Process>) -> Option<Place> {
    let app = std::os::unix::process::parent_id();
    let comes_to_front = libc::pid_t::try_from(app)
        .ok()
        .and_then(NSRunningApplication::runningApplicationWithProcessIdentifier)
        .map(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular);
    floating::place(app, std::process::id(), comes_to_front, front)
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
    /// The size of the content view the server last gave or was last told.
    size: Cell<(u32, u32)>,
    /// The server is changing the window, whose sizes on the way are nobody's news.
    own: Cell<bool>,
    /// It has been asked to be shown, and so is where its user may have left it.
    is_shown: Cell<bool>,
    /// It is off the screen because the app is not in front.
    is_held_back: Cell<bool>,
}

define_class!(
    // SAFETY: `NSObject` asks nothing of a subclass, and there is no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Rc<State>]
    struct Delegate;

    // SAFETY: the protocol of `NSObject`, which the superclass gives.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: the methods have the protocol's signatures.
    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, _: &NSWindow) -> bool {
            served::deliver(self.ivars().id, Event::Close);
            false
        }

        #[unsafe(method(windowWillResize:toSize:))]
        fn will_resize(&self, window: &NSWindow, frame: NSSize) -> NSSize {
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
                served::deliver(state.id, Event::Resized(size));
            }
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn did_become_key(&self, _: &NSNotification) {
            served::deliver(self.ivars().id, Event::Focus(true));
        }

        #[unsafe(method(windowDidResignKey:))]
        fn did_resign_key(&self, _: &NSNotification) {
            served::deliver(self.ivars().id, Event::Focus(false));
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
        #[unsafe(method(setLevel:))]
        fn probe_set_level(&self, level: NSWindowLevel) {
            eprintln!(
                "probe {} server {} setLevel {level} on window {}:\n{}",
                probe_at(),
                std::process::id(),
                self.windowNumber(),
                std::backtrace::Backtrace::force_capture(),
            );
            // SAFETY: the superclass's method, with its argument.
            let () = unsafe { msg_send![super(self), setLevel: level] };
        }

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
pub(crate) struct Windows;

pub(crate) struct Window {
    window: Retained<KeyWindow>,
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
        Windows
    }

    /// AppKit puts no window of one process into a window of another's.
    pub(crate) fn create_inside(&mut self, _: Parent) -> io::Result<Window> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "macOS has no editor inside another app's window; `open` shows it in a window of the server's",
        ))
    }

    pub(crate) fn create(&mut self, title: &str) -> io::Result<Window> {
        let (_, mtm) = application()?;
        thread_local! {
            static LAST: Cell<WindowId> = const { Cell::new(0) };
        }
        let id = LAST.get() + 1;
        LAST.set(id);
        let state = Rc::new(State {
            id,
            size: Cell::new((1, 1)),
            own: Cell::new(false),
            is_shown: Cell::new(false),
            is_held_back: Cell::new(false),
        });
        let rect = NSRect::new(NSPoint::ZERO, NSSize::new(1.0, 1.0));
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
        let delegate = Delegate::alloc(mtm).set_ivars(Rc::clone(&state));
        // SAFETY: `NSObject`'s initialiser.
        let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
        // SAFETY: the `Window` keeps the reference, so closing must not release one.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(title));
        window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        OURS.with_borrow_mut(|windows| windows.push(Weak::from_retained(&window)));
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
    pub(crate) fn show(&self) {
        let Ok((app, _)) = application() else { return };
        let said = place_by(front());
        let place = said.unwrap_or_else(|| PLACE.get());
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
        probe_event("shown");
        if said.is_none() {
            LOOKED.set(0);
            look_after(0);
        }
    }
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
