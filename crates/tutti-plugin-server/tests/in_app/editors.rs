//! An Audio Unit's editor inside a view of the app's. The windows are never put on the screen, and
//! nothing is heard.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ffi::{CStr, c_void};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use libtest_mimic::Trial;
use objc2::rc::{Retained, Weak, autoreleasepool};
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{ClassType as _, DefinedClass as _, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSAutoresizingMaskOptions,
    NSBackingStoreType, NSEvent, NSEventModifierFlags, NSEventType, NSFloatingWindowLevel, NSMenu,
    NSNormalWindowLevel, NSPanel, NSView, NSViewFrameDidChangeNotification, NSWindow,
    NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol, NSPoint,
    NSRect, NSSize, NSString,
};
use tutti_plugin_client::raw_window_handle::{
    AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
};
use tutti_plugin_client::tutti_plugin_db::{AuId, PluginId};
use tutti_plugin_client::{
    Editor, EditorSize, Loaded, Notice, Report, RestartReasons, StatePurpose,
};

use super::{
    ErrorKind, LONG, Timeouts, default_mode, drive, host, hosting_processes, load, load_in_app,
    playing, render, server, set_in_app_open_limit, turn, turn_until,
};

/// The size of the app's view in every trial.
const VIEW: NSSize = NSSize {
    width: 1000.0,
    height: 800.0,
};

/// What a view of the app's does and says.
struct Ivars {
    is_flipped: bool,
    /// Set when the view is freed.
    freed: Arc<Freed>,
}

#[derive(Default)]
struct Freed(AtomicBool);

/// Held by a view's ivars, so that the view's end sets the flag.
struct SetsWhenDropped(Arc<Freed>);

impl Drop for SetsWhenDropped {
    fn drop(&mut self) {
        self.0.0.store(true, Ordering::Release);
    }
}

struct AppViewIvars {
    view: Ivars,
    /// The window is closed as soon as something is put into the view.
    closes_window_on_add: Cell<bool>,
    _end: SetsWhenDropped,
}

define_class!(
    // SAFETY: `NSView` may be subclassed, these two methods are for that, and there is no `Drop`.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppViewIvars]
    struct AppView;

    impl AppView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            self.ivars().view.is_flipped
        }

        #[unsafe(method(didAddSubview:))]
        fn did_add_subview(&self, _: &NSView) {
            if self.ivars().closes_window_on_add.replace(false)
                && let Some(window) = self.window()
            {
                println!("closing the window from didAddSubview");
                window.close();
            }
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }
    }
);

impl HasWindowHandle for AppView {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let view: &NSView = self;
        let raw = RawWindowHandle::AppKit(AppKitWindowHandle::new(
            std::ptr::NonNull::from(view).cast(),
        ));
        // SAFETY: the view is alive while `self` is borrowed.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

fn marker() -> MainThreadMarker {
    MainThreadMarker::new().expect("the main thread")
}

/// The app, which a unit in a process of its own needs for its view.
fn application() {
    let _app = NSApplication::sharedApplication(marker());
}

fn frame(size: NSSize) -> NSRect {
    NSRect::new(NSPoint::ZERO, size)
}

/// A view in no window, and the record of its end.
fn view(is_flipped: bool) -> (Retained<AppView>, Arc<Freed>) {
    let freed = Arc::new(Freed::default());
    let ivars = AppViewIvars {
        view: Ivars {
            is_flipped,
            freed: Arc::clone(&freed),
        },
        closes_window_on_add: Cell::new(false),
        _end: SetsWhenDropped(Arc::clone(&freed)),
    };
    let view = AppView::alloc(marker()).set_ivars(ivars);
    // SAFETY: `NSView`'s designated initialiser.
    let view: Retained<AppView> = unsafe { msg_send![super(view), initWithFrame: frame(VIEW)] };
    (view, freed)
}

/// A window of the app's with one view of it in it, never shown.
fn window(is_flipped: bool) -> (Retained<NSWindow>, Retained<AppView>) {
    let mtm = marker();
    // SAFETY: the designated initialiser, with its argument types.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame(VIEW),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: the `Retained` keeps the reference, so closing must not release one.
    unsafe { window.setReleasedWhenClosed(false) };
    let (view, _) = view(is_flipped);
    window
        .contentView()
        .expect("a content view")
        .addSubview(&view);
    (window, view)
}

fn equalizer() -> PluginId {
    PluginId::Au(AuId {
        kind: *b"aufx",
        subtype: *b"greq",
        manufacturer: *b"appl",
    })
}

/// The reports of `loaded` that have arrived, as notices.
fn notices(reports: &mut tutti_plugin_client::Reports, into: &mut Vec<Notice>) {
    while let Some(report) = reports.try_next() {
        if let Report::Notice(notice) = report {
            into.push(notice);
        }
    }
}

/// Turns the loop until `view` has no subview.
fn turn_until_empty(view: &NSView) {
    turn_until("the editor is out of the view", || {
        view.subviews().count() == 0
    });
}

/// Says that an open took so long that the unit was asked again: for no answer, or for one that
/// showed nothing, which was then cured.
fn say_a_slow_open(began: Instant) {
    let took = began.elapsed();
    if took > Duration::from_secs(1) {
        println!("asked again: an open took {took:?}");
    }
}

/// Opens the editor of `loaded` in `view`, which is to show the unit's view.
fn open(loaded: &mut Loaded, view: &AppView) -> EditorSize {
    let mut editor = loaded.plugin.editor().expect("an editor");
    let began = Instant::now();
    let size = drive(&mut editor.open_in(view, 2.0)).expect("the editor opens");
    say_a_slow_open(began);
    if let Err(why) = shows_the_units_view(view, size) {
        panic!("{why}");
    }
    size
}

/// Fails if the editor in `view`, answered with `size`, has nothing of the unit's in it: for a view
/// it could not make, the system gives one a point each way with nothing inside.
fn shows_the_units_view(view: &NSView, size: EditorSize) -> Result<(), String> {
    let units = the_container(view).subviews().objectAtIndex(0);
    let inside = units.subviews().count();
    // The unit's own frame too: a view with no size is answered as 600 by 400.
    let own = units.frame().size;
    if size.width > 1 && size.height > 1 && own.width > 1.0 && own.height > 1.0 && inside > 0 {
        Ok(())
    } else {
        Err(format!(
            "an empty view: {size:?}, the unit's {own:?}, with {inside} views in it"
        ))
    }
}

/// The unit's view, in the container of the one editor in `view`.
fn the_units_view(view: &NSView) -> Retained<NSView> {
    the_container(view).subviews().objectAtIndex(0)
}

fn the_container(view: &NSView) -> Retained<NSView> {
    let subviews = view.subviews();
    assert_eq!(subviews.count(), 1, "one view of the server's");
    subviews.objectAtIndex(0)
}

fn an_editor_opens_at_the_top_left_of_the_apps_view_and_closes() {
    application();
    let server = server();
    for is_flipped in [false, true] {
        let mut loaded = load(&server.connector());
        let (_window, view) = window(is_flipped);
        assert!(
            loaded
                .plugin
                .editor()
                .expect("an editor")
                .can_open_in(&*view)
        );
        let size = open(&mut loaded, &view);
        let container = the_container(&view);
        let frame = container.frame();
        assert_eq!(
            (frame.size.width, frame.size.height),
            (f64::from(size.width), f64::from(size.height))
        );
        let top = if is_flipped {
            0.0
        } else {
            VIEW.height - frame.size.height
        };
        assert_eq!((frame.origin.x, frame.origin.y), (0.0, top), "{is_flipped}");
        assert_eq!(container.subviews().count(), 1, "the unit's view");
        let mut editor = loaded.plugin.editor().expect("an editor");
        assert!(editor.is_open());
        drive(&mut editor.close()).expect("closes");
        assert_eq!(view.subviews().count(), 0);
    }
}

fn the_server_in_the_app_takes_no_view_out_of_a_window() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let mut editor = loaded.plugin.editor().expect("an editor");
    let (alone, _) = view(false);
    let error = drive(&mut editor.open_in(&*alone, 1.0)).expect_err("in no window");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
}

const TITLE: &str = "a trial's editor";

/// The windows of the server's in this program, by their title: those that are open.
fn panels() -> Vec<Retained<NSWindow>> {
    autoreleasepool(|_| {
        let windows = NSApplication::sharedApplication(marker()).windows();
        (0..windows.count())
            .map(|index| windows.objectAtIndex(index))
            // A closed one stays in the app's list while something holds it.
            .filter(|window| window.delegate().is_some() && window.title().to_string() == TITLE)
            .collect()
    })
}

/// Opens the editor of `loaded` in a window of its own, which is to show the unit's view.
fn open_window(loaded: &mut Loaded) -> Retained<NSWindow> {
    let began = Instant::now();
    drive(
        &mut loaded
            .plugin
            .editor()
            .expect("an editor")
            .open_window(TITLE),
    )
    .expect("the window opens");
    say_a_slow_open(began);
    let open = panels();
    assert_eq!(open.len(), 1, "one window of the server's");
    open[0].clone()
}

/// The unit's view in `panel`.
fn in_panel(panel: &NSWindow) -> Retained<NSView> {
    let content = panel.contentView().expect("a content view");
    assert_eq!(content.subviews().count(), 1, "the unit's view");
    content.subviews().objectAtIndex(0)
}

fn close(loaded: &mut Loaded) {
    drive(&mut loaded.plugin.editor().expect("an editor").close()).expect("closes");
}

fn turn_until_no_window() {
    turn_until("the window is gone", || panels().is_empty());
}

/// The app's activation policy for one trial, put back as the trial ends, also by a panic.
struct Policy(Retained<NSApplication>, NSApplicationActivationPolicy);

impl Policy {
    fn set(policy: NSApplicationActivationPolicy) -> Policy {
        let app = NSApplication::sharedApplication(marker());
        let before = app.activationPolicy();
        app.setActivationPolicy(policy);
        Policy(app, before)
    }
}

impl Drop for Policy {
    fn drop(&mut self) {
        let is_restored = self.0.setActivationPolicy(self.1) && self.0.activationPolicy() == self.1;
        // A second panic in a trial's unwinding would end the program.
        assert!(
            is_restored || std::thread::panicking(),
            "the app's activation policy was not put back"
        );
    }
}

/// Asks for the app to be in front, which a system may not grant; whether it is.
fn activate(app: &NSApplication) -> bool {
    // `activate` is macOS 14's; this works there and before it.
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    turn_for(Duration::from_secs(2));
    app.isActive()
}

/// A panel of the server's, held by nothing of the trial's.
fn weak_panel(loaded: &mut Loaded) -> Weak<NSWindow> {
    autoreleasepool(|_| Weak::from_retained(&open_window(loaded)))
}

/// Fails unless the panel is off the screen now and freed once the loop has turned.
fn turn_until_freed(panel: &Weak<NSWindow>) {
    autoreleasepool(|_| {
        assert!(panel.load().is_none_or(|panel| !panel.isVisible()));
    });
    turn_until("the panel is freed", || {
        autoreleasepool(|_| panel.load().is_none())
    });
}

/// How often the app has been told that the editor closed, once nothing more has come.
fn times_told_closed(loaded: &mut Loaded, told: &mut Vec<Notice>) -> usize {
    turn_for(Duration::from_secs(1));
    notices(&mut loaded.reports, told);
    told.iter().filter(|n| **n == Notice::EditorClosed).count()
}

fn an_editor_opens_in_a_window_of_the_apps_process_and_closes() {
    application();
    let app = NSApplication::sharedApplication(marker());
    let (policy, main) = (app.activationPolicy(), app.mainWindow());
    let server = server();
    let mut loaded = load(&server.connector());
    let weak = autoreleasepool(|_| {
        let panel = open_window(&mut loaded);
        let unit = in_panel(&panel);
        let own = unit.frame().size;
        assert!(
            own.width > 1.0 && own.height > 1.0,
            "an empty view: {own:?}"
        );
        assert!(unit.subviews().count() > 0, "nothing in the unit's view");
        let size = drive(&mut loaded.plugin.editor().expect("an editor").size()).expect("a size");
        let size = (f64::from(size.width), f64::from(size.height));
        let content = panel.contentView().expect("a content view").frame().size;
        assert_eq!((content.width, content.height), size);
        assert_eq!((own.width, own.height), size, "the unit's view");
        assert!(panel.downcast_ref::<NSPanel>().is_some(), "{panel:?}");
        // What is the app's is left as it was.
        assert!(!panel.canBecomeMainWindow());
        assert_eq!(app.activationPolicy(), policy);
        assert_eq!(app.mainWindow(), main);
        // A program with no Dock icon has an ordinary window.
        assert!(policy != NSApplicationActivationPolicy::Regular);
        assert_eq!(panel.level(), NSNormalWindowLevel);
        assert!(!panel.hidesOnDeactivate());
        Weak::from_retained(&panel)
    });
    close(&mut loaded);
    assert!(panels().is_empty());
    turn_until_freed(&weak);
}

fn the_window_of_an_app_with_a_dock_icon_floats_over_its_own() {
    let _policy = Policy::set(NSApplicationActivationPolicy::Regular);
    let app = NSApplication::sharedApplication(marker());
    let server = server();
    let mut loaded = load(&server.connector());
    let panel = open_window(&mut loaded);
    assert_eq!(panel.level(), NSFloatingWindowLevel);
    assert!(panel.hidesOnDeactivate());
    // Away while the app is not in front, and there once it is.
    println!("the app is active: {}", app.isActive());
    assert!(
        app.isActive() || !panel.isVisible(),
        "shown over another app"
    );
    if activate(&app) {
        assert!(panel.isVisible(), "not shown with the app in front");
    } else {
        println!("the system did not activate the app: its appearing was not tried");
    }
    close(&mut loaded);
}

/// A panel of the app's own, never shown.
fn apps_panel() -> Retained<NSPanel> {
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(marker()),
        frame(VIEW),
        NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
        NSBackingStoreType::Buffered,
        false,
    );
    // SAFETY: the `Retained` keeps the reference, so closing must not release one.
    unsafe { panel.setReleasedWhenClosed(false) };
    panel
}

fn a_closing_window_gives_the_keyboard_to_the_one_that_had_it_last() {
    let _policy = Policy::set(NSApplicationActivationPolicy::Regular);
    let app = NSApplication::sharedApplication(marker());
    let server = server();
    let mut loaded = load(&server.connector());
    if !activate(&app) {
        println!("the system did not activate the app: the keyboard was not tried");
        return;
    }
    // A window of the app's stays its main one, to which AppKit would give the keyboard by
    // itself. A panel of the app's had it last.
    let (main, _) = window(false);
    let last = apps_panel();
    main.makeKeyAndOrderFront(None);
    turn_for(Duration::from_millis(300));
    last.makeKeyAndOrderFront(None);
    turn_for(Duration::from_millis(300));
    assert!(main.isMainWindow() && last.isKeyWindow(), "not set up");
    let panel = open_window(&mut loaded);
    turn_for(Duration::from_millis(300));
    assert!(panel.isKeyWindow(), "the panel has not the keyboard");
    close(&mut loaded);
    turn_for(Duration::from_millis(300));
    assert!(last.isKeyWindow(), "the keyboard went elsewhere");
    last.close();
    main.close();
}

fn a_window_the_user_closes_is_told_once() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let mut told = Vec::new();
    // As the user does, and then as the app may, with `NSWindow`'s `close`, which asks nobody.
    for by_the_user in [true, false] {
        let weak = weak_panel(&mut loaded);
        notices(&mut loaded.reports, &mut told);
        told.clear();
        autoreleasepool(|_| {
            let panel = weak.load().expect("open");
            if by_the_user {
                panel.performClose(None);
            } else {
                panel.close();
            }
        });
        turn_until("the app is told", || {
            notices(&mut loaded.reports, &mut told);
            told.contains(&Notice::EditorClosed)
        });
        turn_until_no_window();
        assert_eq!(times_told_closed(&mut loaded, &mut told), 1, "{told:?}");
        turn_until_freed(&weak);
    }
}

fn escape_does_not_close_the_window() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let panel = open_window(&mut loaded);
    let escape = NSString::from_str("\u{1b}");
    // SAFETY: the class's constructor, with its argument types; no context is needed.
    let event: Option<Retained<NSEvent>> = unsafe {
        msg_send![
            NSEvent::class(),
            keyEventWithType: NSEventType::KeyDown,
            location: NSPoint::ZERO,
            modifierFlags: NSEventModifierFlags::empty(),
            timestamp: 0.0f64,
            windowNumber: panel.windowNumber(),
            context: None::<&AnyObject>,
            characters: &*escape,
            charactersIgnoringModifiers: &*escape,
            isARepeat: false,
            keyCode: 0x35u16
        ]
    };
    panel.sendEvent(&event.expect("a key event"));
    // What AppKit makes of the key in a panel.
    // SAFETY: an action, with no sender.
    let () = unsafe { msg_send![&*panel, cancelOperation: None::<&AnyObject>] };
    turn_for(Duration::from_millis(500));
    assert_eq!(panels().len(), 1, "closed by Escape");
    close(&mut loaded);
}

/// An app that says no to ending with its last window, and counts how often it was asked.
#[derive(Default)]
struct Asked(Cell<u32>);

define_class!(
    // SAFETY: `NSObject` asks nothing of a subclass, and there is no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Asked]
    struct Counting;

    // SAFETY: the protocol of `NSObject`, which the superclass gives.
    unsafe impl NSObjectProtocol for Counting {}

    // SAFETY: the method has the protocol's signature.
    unsafe impl NSApplicationDelegate for Counting {
        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate(&self, _: &NSApplication) -> bool {
            self.ivars().0.set(self.ivars().0.get() + 1);
            false
        }
    }

    impl Counting {
        #[unsafe(method(stopRun:))]
        fn stop_run(&self, _: Option<&AnyObject>) {
            let app = NSApplication::sharedApplication(marker());
            app.stop(None);
            // `stop` is looked at after an event.
            // SAFETY: the class's constructor, with its argument types; no context is needed.
            let event: Option<Retained<NSEvent>> = unsafe {
                msg_send![
                    NSEvent::class(),
                    otherEventWithType: NSEventType::ApplicationDefined,
                    location: NSPoint::ZERO,
                    modifierFlags: NSEventModifierFlags::empty(),
                    timestamp: 0.0f64,
                    windowNumber: 0isize,
                    context: None::<&AnyObject>,
                    subtype: 0i16,
                    data1: 0isize,
                    data2: 0isize
                ]
            };
            app.postEvent_atStart(&event.expect("an event"), true);
        }
    }
);

/// Closes `window` with `action`, `close` or `performClose:`, while the application runs, as an
/// app's windows are closed.
fn close_while_running(app: &NSApplication, delegate: &Counting, window: &NSWindow, action: Sel) {
    // SAFETY: an action of the window's, which takes no argument or a sender that may be nil.
    let () = unsafe {
        msg_send![
            window,
            performSelector: action,
            withObject: None::<&AnyObject>,
            afterDelay: 0.1f64
        ]
    };
    run_app(app, delegate);
}

/// Runs the application itself for a moment, which is where AppKit counts its windows.
fn run_app(app: &NSApplication, delegate: &Counting) {
    // SAFETY: a method of the delegate's, with no argument.
    let () = unsafe {
        msg_send![
            delegate,
            performSelector: sel!(stopRun:),
            withObject: None::<&AnyObject>,
            afterDelay: 0.5f64
        ]
    };
    app.run();
}

fn a_window_is_not_counted_as_the_apps_last_one() {
    let _policy = Policy::set(NSApplicationActivationPolicy::Accessory);
    let app = NSApplication::sharedApplication(marker());
    let delegate = Counting::alloc(marker()).set_ivars(Asked::default());
    // SAFETY: `NSObject`'s initialiser.
    let delegate: Retained<Counting> = unsafe { msg_send![super(delegate), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    let asked = || delegate.ivars().0.get();
    let server = server();
    let mut loaded = load(&server.connector());
    // The control: a plain window that closes as the last one is asked about.
    let (control, _) = window(false);
    control.orderFrontRegardless();
    run_app(&app, &delegate);
    close_while_running(&app, &delegate, &control, sel!(close));
    let by_the_control = asked();
    assert!(by_the_control > 0, "nothing was asked: this proves nothing");
    // The panel as the only window of the app's.
    autoreleasepool(|_| drop(open_window(&mut loaded)));
    run_app(&app, &delegate);
    // Closed by the server, which takes the request as the application runs.
    let mut closing = loaded.plugin.editor().expect("an editor").close();
    run_app(&app, &delegate);
    drive(&mut closing).expect("closes");
    assert!(panels().is_empty());
    assert_eq!(asked(), by_the_control, "the panel was counted");
    // And closed by the user.
    let panel = open_window(&mut loaded);
    run_app(&app, &delegate);
    close_while_running(&app, &delegate, &panel, sel!(performClose:));
    assert_eq!(asked(), by_the_control, "the panel was counted");
    turn_until_no_window();
    // And closed by the app, as the control was.
    let panel = open_window(&mut loaded);
    run_app(&app, &delegate);
    assert!(panel.isVisible(), "nothing to close: this proves nothing");
    close_while_running(&app, &delegate, &panel, sel!(close));
    assert_eq!(asked(), by_the_control, "the panel was counted");
    turn_until_no_window();
    app.setDelegate(None);
}

fn a_window_is_not_listed_in_the_windows_menu() {
    let _policy = Policy::set(NSApplicationActivationPolicy::Accessory);
    let app = NSApplication::sharedApplication(marker());
    let menu = NSMenu::new(marker());
    app.setWindowsMenu(Some(&menu));
    let server = server();
    let mut loaded = load(&server.connector());
    let (control, _) = window(false);
    control.setTitle(&NSString::from_str("the control"));
    control.orderFrontRegardless();
    turn_for(Duration::from_millis(300));
    let before = menu.numberOfItems();
    println!("the menu with a window of the app's: {before} items");
    assert!(
        before > 0,
        "the app's own is not listed: this proves nothing"
    );
    let panel = open_window(&mut loaded);
    turn_for(Duration::from_millis(300));
    assert_eq!(menu.numberOfItems(), before, "the panel is listed");
    assert!(panel.isExcludedFromWindowsMenu());
    close(&mut loaded);
    control.close();
    app.setWindowsMenu(None);
}

/// The server alone sizes the unit's view: a panel that the app resizes does not grow it.
fn a_window_the_app_resizes_does_not_grow_the_units_view() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let panel = open_window(&mut loaded);
    let unit = in_panel(&panel);
    let own = unit.frame().size;
    // As a view that resizes by itself with the one it is in. Said after the open, so that the
    // server does not give it the window's new size itself.
    unit.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    let larger = NSSize::new(own.width + 100.0, own.height + 80.0);
    panel.setContentSize(larger);
    turn_for(Duration::from_millis(500));
    let content = panel.contentView().expect("a content view").frame().size;
    assert_eq!(content, larger);
    assert_eq!(unit.frame().size, own);
    close(&mut loaded);
}

fn a_view_is_the_same_in_a_window_and_in_a_view_of_the_apps() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let first = in_panel(&open_window(&mut loaded));
    close(&mut loaded);
    let (_window, view) = window(false);
    open(&mut loaded, &view);
    assert_eq!(
        Retained::as_ptr(&the_units_view(&view)),
        Retained::as_ptr(&first)
    );
    close(&mut loaded);
    let again = in_panel(&open_window(&mut loaded));
    assert_eq!(Retained::as_ptr(&again), Retained::as_ptr(&first));
    close(&mut loaded);
}

fn a_window_goes_with_its_plugin_its_controller_and_the_server() {
    application();
    let first = server();
    let mut loaded = load(&first.connector());
    let weak = weak_panel(&mut loaded);
    drop(loaded);
    turn_until_no_window();
    turn_until_freed(&weak);

    let loaded = load(&first.connector());
    let ports = loaded.ports.clone();
    let setup = tutti_plugin_client::Setup::new(
        tutti_plugin_client::tutti_units::SampleRate::HZ_48000,
        tutti_plugin_client::tutti_buffers::MaxBlock::new(
            tutti_plugin_client::tutti_units::Samples::new(super::FRAMES),
        )
        .expect("a block size"),
        tutti_plugin_client::Layout::default_for(&ports),
    );
    let plugin = loaded.plugin;
    let (mut controller, processor) = drive(&mut plugin.activate::<f32>(setup)).expect("activates");
    drive(&mut controller.editor().expect("an editor").open_window(TITLE)).expect("opens");
    assert_eq!(panels().len(), 1);
    drop((controller, processor));
    turn_until_no_window();

    let mut loaded = load(&first.connector());
    let weak = weak_panel(&mut loaded);
    drop(first);
    turn_until_no_window();
    turn_until_freed(&weak);
}

/// An open still on its way leaves no window, whether it is closed or its plugin goes.
fn an_open_of_a_window_on_its_way_is_called_off() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let mut editor = loaded.plugin.editor().expect("an editor");
    let mut opening = editor.open_window(TITLE);
    drive(&mut editor.close()).expect("closes");
    let answer = drive(&mut opening);
    println!("closed on its way: {answer:?}");
    if let Err(error) = answer {
        assert_eq!(error.kind(), ErrorKind::Gone);
    }
    turn_for(Duration::from_secs(2));
    assert!(panels().is_empty(), "a window of a closed open");

    let mut opening = loaded
        .plugin
        .editor()
        .expect("an editor")
        .open_window(TITLE);
    drop(loaded);
    println!("dropped on its way: {:?}", drive(&mut opening));
    turn_for(Duration::from_secs(2));
    assert!(panels().is_empty(), "a window of a dropped plugin");
}

fn a_unit_that_ends_while_its_window_opens_leaves_none() {
    application();
    let server = server();
    let before = hosting_processes();
    let mut loaded = load(&server.connector());
    let hosts = units_process(&before);
    assert!(
        !hosts.is_empty(),
        "no process of Apple's came to host the unit"
    );
    let mut opening = loaded
        .plugin
        .editor()
        .expect("an editor")
        .open_window(TITLE);
    // The open is under way when the unit's process ends.
    turn(default_mode(), Duration::from_millis(10));
    for id in hosts {
        let said = said_by("kill", &["-9", &id.to_string()]);
        println!("kill -9 {id}: {said}");
    }
    println!("ended while it opened: {:?}", drive(&mut opening));
    let reload = Notice::Restart(RestartReasons::RELOAD);
    let mut told = Vec::new();
    turn_until("the app is told to load it again", || {
        notices(&mut loaded.reports, &mut told);
        told.contains(&reload)
    });
    turn_until_no_window();
}

/// Set for this program run again as an app that has made no `NSApplication`.
pub(super) const NO_APPLICATION: &str = "TUTTI_IN_APP_NO_APPLICATION";

/// What that app says once it has tried what it was run for.
const TRIED_WITHOUT: &str = "both opens were refused";

/// Without an `NSApplication`, which the server does not make, both opens fail alike. In a program
/// of its own: the other trials of this one make the application.
pub(super) fn open_without_an_application() -> ! {
    super::name_trial("the app with no NSApplication");
    super::say_which_trial_panics();
    unsafe extern "C" {
        #[link_name = "NSApp"]
        static mut APPLICATION: *mut AnyObject;
    }
    // SAFETY: AppKit's global, read on the main thread.
    let is_there = || !unsafe { (&raw const APPLICATION).read() }.is_null();
    autoreleasepool(|_| {
        assert!(!is_there(), "an application before anything");
        let server = server();
        let mut loaded = load(&server.connector());
        assert!(!is_there(), "the load made the application");
        // In no window: a window would make the application.
        let (view, _) = view(false);
        assert!(!is_there(), "a view made the application");
        let mut editor = loaded.plugin.editor().expect("an editor");
        for (which, answer) in [
            ("open_window", drive(&mut editor.open_window(TITLE))),
            (
                "open_in",
                drive(&mut editor.open_in(&*view, 1.0)).map(|_| ()),
            ),
        ] {
            let error = answer.expect_err(which);
            assert_eq!(error.kind(), ErrorKind::Unsupported, "{which}: {error}");
        }
        assert!(!is_there(), "the server made the application");
    });
    println!("{TRIED_WITHOUT}");
    std::process::exit(0);
}

fn an_editor_needs_the_apps_application() {
    let said = super::run_again(NO_APPLICATION, "1");
    assert!(said.contains(TRIED_WITHOUT), "it ended early: {said}");
}

fn a_unit_that_ends_while_it_plays_closes_its_window() {
    with_a_killed_unit(true, true);
}

fn a_unit_that_ends_while_it_is_idle_closes_its_window() {
    with_a_killed_unit(false, true);
}

fn a_server_of_its_own_puts_no_editor_into_a_view() {
    application();
    let mut loading = tutti_plugin_client::load(
        env!("CARGO_BIN_EXE_tutti-plugin-server"),
        equalizer(),
        &host(),
        Timeouts::new(),
    );
    let mut loaded = drive(&mut loading).expect("loads");
    let (_window, view) = window(false);
    let mut editor = loaded.plugin.editor().expect("an editor");
    assert!(!editor.can_open_in(&*view));
    let error = drive(&mut editor.open_in(&*view, 1.0)).expect_err("another process");
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(view.subviews().count(), 0);
}

fn the_editor_goes_with_its_plugin_its_controller_and_the_server() {
    application();
    let first = server();

    let mut loaded = load(&first.connector());
    let (_closing_window, closing) = window(false);
    open(&mut loaded, &closing);
    drive(&mut loaded.plugin.close()).expect("closes");
    assert_eq!(closing.subviews().count(), 0);

    let (_client, mut controller, _processor) = playing(&first.connector());
    let (_dropping_window, dropping) = window(false);
    drive(
        &mut controller
            .editor()
            .expect("an editor")
            .open_in(&*dropping, 1.0),
    )
    .expect("opens");
    drop(controller);
    turn_until_empty(&dropping);

    let mut left = load(&first.connector());
    let (_left_window, left_view) = window(false);
    open(&mut left, &left_view);
    drop(first);
    turn_until_empty(&left_view);
}

fn a_window_the_app_closes_closes_the_editor() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let (window, view) = window(false);
    open(&mut loaded, &view);
    let mut told = Vec::new();
    notices(&mut loaded.reports, &mut told);
    assert!(!told.contains(&Notice::EditorClosed), "{told:?}");
    window.close();
    turn_until("the app is told", || {
        notices(&mut loaded.reports, &mut told);
        told.contains(&Notice::EditorClosed)
    });
    assert_eq!(view.subviews().count(), 0);
}

/// The container follows the view into another window: a dock, or an undock.
fn a_view_moved_to_another_window_takes_the_editor_with_it() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let (first, view) = window(false);
    open(&mut loaded, &view);
    let (second, _other) = window(false);
    view.removeFromSuperview();
    second
        .contentView()
        .expect("a content view")
        .addSubview(&view);

    let mut told = Vec::new();
    first.close();
    let until = Instant::now() + Duration::from_millis(300);
    while Instant::now() < until {
        turn(default_mode(), Duration::from_millis(10));
    }
    notices(&mut loaded.reports, &mut told);
    assert!(!told.contains(&Notice::EditorClosed), "{told:?}");
    assert_eq!(view.subviews().count(), 1);

    second.close();
    turn_until("the app is told", || {
        notices(&mut loaded.reports, &mut told);
        told.contains(&Notice::EditorClosed)
    });
    assert_eq!(view.subviews().count(), 0);
}

/// A handle of the app's view, as another thread of the app's might have one.
struct At(usize);

impl HasWindowHandle for At {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let view = std::ptr::NonNull::new(self.0 as *mut std::ffi::c_void).expect("a view");
        let raw = RawWindowHandle::AppKit(AppKitWindowHandle::new(view));
        // SAFETY: the trial's view outlives the thread that has this.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

fn a_view_is_taken_on_the_main_thread_alone() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let (_window, view) = window(false);
    let address = Retained::as_ptr(&view) as usize;
    let mut editor = loaded.plugin.editor().expect("an editor");
    let mut reply = std::thread::scope(|scope| {
        scope
            .spawn(|| editor.open_in(&At(address), 1.0))
            .join()
            .expect("the thread")
    });
    let error = drive(&mut reply).expect_err("not the main thread");
    assert_eq!(error.kind(), ErrorKind::WrongThread);
    assert_eq!(view.subviews().count(), 0);
}

/// The view is kept from the call, not read later by its address.
fn the_app_may_let_its_view_go_before_the_open_is_served() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let (_window, _other) = window(false);
    let mut reply = autoreleasepool(|_| {
        let (_gone_window, gone) = window(false);
        let mut editor = loaded.plugin.editor().expect("an editor");
        let reply = editor.open_in(&*gone, 1.0);
        gone.removeFromSuperview();
        reply
    });
    let error = drive(&mut reply).expect_err("the view has left its window");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
}

/// What the server keeps of the app's view it lets go of, whatever becomes of the open.
fn the_apps_view_is_let_go_of() {
    application();

    fn freed(what: &str, record: &Arc<Freed>) {
        turn_until(what, || record.0.load(Ordering::Acquire));
    }

    /// Opens in a view of a window of its own with `then`, and gives the record of the view's end.
    fn in_a_view(then: impl FnOnce(&AppView)) -> Arc<Freed> {
        autoreleasepool(|_| {
            let (window, view) = window(false);
            then(&view);
            let record = Arc::clone(&view.ivars().view.freed);
            view.removeFromSuperview();
            drop(window);
            record
        })
    }

    let first = server();
    let mut loaded = load(&first.connector());
    let record = in_a_view(|view| {
        open(&mut loaded, view);
        drive(&mut loaded.plugin.editor().expect("an editor").close()).expect("closes");
    });
    freed("after a close", &record);

    // The second open is refused: the editor is open.
    let (_window, shown) = window(false);
    open(&mut loaded, &shown);
    let record = in_a_view(|view| {
        let mut editor = loaded.plugin.editor().expect("an editor");
        let error = drive(&mut editor.open_in(view, 1.0)).expect_err("open already");
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    });
    freed("after a refused open", &record);

    let mut cut = load(&first.connector());
    let record = in_a_view(|view| {
        let mut editor = cut.plugin.editor().expect("an editor");
        let _unserved = editor.open_in(view, 1.0);
        cut.server.kill();
    });
    freed("after its connection was cut", &record);

    let mut last = load(&first.connector());
    let record = in_a_view(|view| {
        let mut editor = last.plugin.editor().expect("an editor");
        let _unserved = editor.open_in(view, 1.0);
        drop(first);
    });
    freed("after the server was dropped", &record);
}

fn position(view: &NSView) -> (f64, f64, f64, f64) {
    let frame = view.frame();
    let NSPoint { x, y } = frame.origin;
    (x, y, frame.size.width, frame.size.height)
}

fn turn_for(time: Duration) {
    let until = Instant::now() + time;
    while Instant::now() < until {
        turn(default_mode(), Duration::from_millis(10));
    }
}

/// The app may let its own view go while a close is still on its way. The unit's view stays with
/// its plugin, out of any window, and goes with it.
fn a_close_on_its_way_lets_go_of_the_apps_view() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let (unit, app_view, mut reply) = autoreleasepool(|_| {
        let (window, view) = window(false);
        open(&mut loaded, &view);
        let unit = Weak::from_retained(&the_units_view(&view));
        let reply = loaded.plugin.editor().expect("an editor").close();
        let freed = Arc::clone(&view.ivars().view.freed);
        view.removeFromSuperview();
        drop(window);
        (unit, freed, reply)
    });
    drive(&mut reply).expect("closes");
    turn_until("the app's view is let go of", || {
        app_view.0.load(Ordering::Acquire)
    });
    autoreleasepool(|_| {
        let unit = unit.load().expect("kept with its plugin");
        assert!(unit.window().is_none(), "out of any window");
    });
    drop(loaded);
    turn_until("the unit's view is let go of", || {
        autoreleasepool(|_| unit.load().is_none())
    });
}

/// Opens `editor` and closes it 30 times, each time in a window of its own, with `while_open` run
/// in between: every open shows the unit's view, which is the one the first showed.
fn open_again_and_again(editor: &mut Editor<'_>, mut while_open: impl FnMut()) {
    let mut first = None;
    for at in 0..30 {
        autoreleasepool(|_| {
            let (_window, view) = window(false);
            let size = drive(&mut editor.open_in(&*view, 1.0)).expect("the editor opens");
            shows_the_units_view(&view, size).unwrap_or_else(|why| panic!("open {at}: {why}"));
            let unit = the_units_view(&view);
            let first = first.get_or_insert_with(|| unit.clone());
            assert!(std::ptr::eq(&**first, &*unit), "open {at}: another view");
            while_open();
            drive(&mut editor.close()).expect("closes");
            assert_eq!(view.subviews().count(), 0);
            assert!(unit.window().is_none(), "open {at}: still in a window");
        });
    }
}

fn an_editor_closed_and_opened_again_is_the_same_view() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let mut editor = loaded.plugin.editor().expect("an editor");
    open_again_and_again(&mut editor, || {});
}

fn an_editor_opens_again_while_blocks_render() {
    application();
    let server = server();
    let (_client, mut controller, mut processor) = playing(&server.connector());
    let is_done = Arc::new(Freed::default());
    let blocks = AtomicU64::new(0);
    std::thread::scope(|scope| {
        // Also when what is below panics, so that the scope ends.
        let _done = SetsWhenDropped(Arc::clone(&is_done));
        let (is_done, blocks) = (Arc::clone(&is_done), &blocks);
        scope.spawn(move || {
            while !is_done.0.load(Ordering::Acquire) {
                render(&mut processor).expect("a block");
                blocks.fetch_add(1, Ordering::Release);
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let mut editor = controller.editor().expect("an editor");
        open_again_and_again(&mut editor, || {
            let before = blocks.load(Ordering::Acquire);
            turn_until("a block renders while the editor is open", || {
                blocks.load(Ordering::Acquire) > before
            });
        });
    });
}

/// A state put back while the editor is hidden: the next open shows the same view of the unit's.
fn an_editor_opens_after_a_state_is_restored_while_it_is_hidden() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let state = drive(&mut loaded.plugin.save(StatePurpose::Project)).expect("saves");
    let open_once = |loaded: &mut Loaded| {
        let (_window, view) = window(false);
        let mut editor = loaded.plugin.editor().expect("an editor");
        let size = drive(&mut editor.open_in(&*view, 1.0)).expect("opens");
        shows_the_units_view(&view, size).expect("the unit's view");
        let shown = the_units_view(&view);
        drive(&mut editor.close()).expect("closes");
        shown
    };
    let first = open_once(&mut loaded);
    drive(&mut loaded.plugin.restore(&state, StatePurpose::Project)).expect("restores");
    let second = open_once(&mut loaded);
    assert_eq!(Retained::as_ptr(&first), Retained::as_ptr(&second));
}

/// The view kept from before the unit's process ended shows nothing: it is not opened again.
fn a_unit_that_ends_while_its_editor_is_hidden_is_not_shown_again() {
    application();
    let server = server();
    let before = hosting_processes();
    let mut loaded = load(&server.connector());
    let hosts = units_process(&before);
    assert!(
        !hosts.is_empty(),
        "no process of Apple's came to host the unit"
    );
    open_and_close(&mut loaded).expect("opens");
    for id in hosts {
        let said = said_by("kill", &["-9", &id.to_string()]);
        println!("kill -9 {id}: {said}");
    }
    let reload = Notice::Restart(RestartReasons::RELOAD);
    let mut told = Vec::new();
    turn_until("the app is told to load it again", || {
        notices(&mut loaded.reports, &mut told);
        told.contains(&reload)
    });
    let (_window, view) = window(false);
    let answer = drive(
        &mut loaded
            .plugin
            .editor()
            .expect("an editor")
            .open_in(&*view, 1.0),
    );
    assert_eq!(
        answer.expect_err("its process ended").kind(),
        ErrorKind::Gone
    );
    assert_eq!(view.subviews().count(), 0);
    open_and_close(&mut load(&server.connector())).expect("a reload opens");
}

fn a_plugin_dropped_leaves_no_view_of_its_units() {
    application();
    let server = server();
    for is_open in [false, true] {
        let unit = autoreleasepool(|_| {
            let mut loaded = load(&server.connector());
            let (_window, view) = window(false);
            open(&mut loaded, &view);
            let unit = Weak::from_retained(&the_units_view(&view));
            if !is_open {
                drive(&mut loaded.plugin.editor().expect("an editor").close()).expect("closes");
                assert!(unit.load().is_some(), "kept with its plugin");
            }
            drop(loaded);
            turn_until_empty(&view);
            unit
        });
        turn_until("the unit's view is let go of", || {
            autoreleasepool(|_| unit.load().is_none())
        });
    }
}

/// The app lays its view out anew: the editor stays at its top left, as large as it was.
fn the_editor_stays_at_the_top_left_of_a_view_that_is_resized() {
    application();
    let server = server();
    for is_flipped in [false, true] {
        let mut loaded = load(&server.connector());
        let (_window, view) = window(is_flipped);
        let size = open(&mut loaded, &view);
        let (width, height) = (f64::from(size.width), f64::from(size.height));
        for new in [NSSize::new(900.0, 700.0), NSSize::new(1200.0, 950.0)] {
            view.setFrameSize(new);
            turn_for(Duration::from_millis(50));
            let top = if is_flipped { 0.0 } else { new.height - height };
            assert_eq!(
                position(&the_container(&view)),
                (0.0, top, width, height),
                "{is_flipped} {new:?}"
            );
        }
        drive(&mut loaded.plugin.editor().expect("an editor").close()).expect("closes");
    }
}

struct ClampIvars {
    most: NSSize,
}

define_class!(
    // SAFETY: `NSObject` has no rule for subclasses, and there is no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ClampIvars]
    struct Clamp;

    impl Clamp {
        /// Takes back what is over the most, as a view that clamps in `setFrameSize:`.
        #[unsafe(method(resized:))]
        fn resized(&self, told: &NSNotification) {
            let Some(view) = told.object().and_then(|of| of.downcast::<NSView>().ok()) else {
                return;
            };
            let (size, most) = (view.frame().size, self.ivars().most);
            let clamped = NSSize::new(size.width.min(most.width), size.height.min(most.height));
            if clamped != size {
                view.setFrameSize(clamped);
            }
        }
    }
);

impl Clamp {
    /// Lets `view` be no larger than `most`, from now on.
    fn new(view: &NSView, most: NSSize) -> Retained<Clamp> {
        let clamp = Clamp::alloc(marker()).set_ivars(ClampIvars { most });
        // SAFETY: `NSObject`'s designated initialiser.
        let clamp: Retained<Clamp> = unsafe { msg_send![super(clamp), init] };
        view.setPostsFrameChangedNotifications(true);
        // SAFETY: the method takes the notification, and the name is AppKit's.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                &clamp,
                sel!(resized:),
                Some(NSViewFrameDidChangeNotification),
                Some(view),
            );
        }
        clamp
    }
}

/// After a resize the container is as large as the unit's view, whatever was asked.
fn a_resize_leaves_the_container_as_large_as_the_units_view() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let (_window, view) = window(false);
    let size = open(&mut loaded, &view);
    let container = the_container(&view);
    let unit = container.subviews().objectAtIndex(0);
    let at_the_top = |size: EditorSize| {
        let (width, height) = (f64::from(size.width), f64::from(size.height));
        (0.0, VIEW.height - height, width, height)
    };
    let more = |width, height| EditorSize::new(size.width + width, size.height + height);
    let mut editor = loaded.plugin.editor().expect("an editor");

    // Apple's delay has one size.
    assert!(!drive(&mut editor.can_resize()).expect("answers"));
    assert_eq!(
        drive(&mut editor.resize(more(100, 80))).expect("answers"),
        size
    );
    assert_eq!(position(&container), at_the_top(size));

    // The same view, as one that resizes.
    unit.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    let larger = more(100, 80);
    assert_eq!(drive(&mut editor.resize(larger)).expect("resizes"), larger);
    assert_eq!(position(&container), at_the_top(larger));

    // And one that takes no more than some size.
    let most = more(140, 110);
    let _clamp = Clamp::new(&unit, NSSize::new(most.width.into(), most.height.into()));
    assert_eq!(
        drive(&mut editor.resize(more(300, 200))).expect("resizes"),
        most
    );
    assert_eq!(position(&container), at_the_top(most));

    // As after `set_size` alone.
    drive(&mut editor.set_size(larger)).expect("sets");
    assert_eq!(position(&container), at_the_top(larger));
    drive(&mut editor.set_size(more(300, 200))).expect("sets");
    assert_eq!(position(&container), at_the_top(most));
}

/// A unit that changes the size of its view is followed, and the app is told.
fn a_size_the_unit_takes_is_followed() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let (_window, view) = window(false);
    let size = open(&mut loaded, &view);
    let container = the_container(&view);
    let unit = container.subviews().objectAtIndex(0);
    let new = EditorSize::new(size.width + 40, size.height + 20);
    let (width, height) = (f64::from(new.width), f64::from(new.height));
    // As the unit's own side of the view would.
    unit.setFrameSize(NSSize::new(width, height));

    let mut told = Vec::new();
    turn_until("the app is told the size", || {
        notices(&mut loaded.reports, &mut told);
        told.contains(&Notice::EditorResize(new))
    });
    assert_eq!(
        position(&container),
        (0.0, VIEW.height - height, width, height)
    );
}

fn a_view_taken_out_of_its_window_and_put_back_keeps_its_editor() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let (window, view) = window(false);
    open(&mut loaded, &view);
    view.removeFromSuperview();
    turn_for(Duration::from_millis(200));
    window
        .contentView()
        .expect("a content view")
        .addSubview(&view);
    turn_for(Duration::from_millis(200));
    let mut told = Vec::new();
    notices(&mut loaded.reports, &mut told);
    assert!(!told.contains(&Notice::EditorClosed), "{told:?}");
    assert_eq!(view.subviews().count(), 1);
    assert!(loaded.plugin.editor().expect("an editor").is_open());
}

/// The keyboard is somewhere else than the editor when it closes: it stays there.
fn the_keyboard_is_left_alone_when_the_editor_does_not_have_it() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let (window, view) = window(false);
    let (other, _) = self::view(false);
    window
        .contentView()
        .expect("a content view")
        .addSubview(&other);
    assert!(window.makeFirstResponder(Some(&view)));
    open(&mut loaded, &view);
    assert!(window.makeFirstResponder(Some(&other)));
    drive(&mut loaded.plugin.editor().expect("an editor").close()).expect("closes");
    let has = window.firstResponder().expect("one has it");
    let other: &NSView = &other;
    assert!(
        std::ptr::addr_eq(&*has, other),
        "it moved from the app's other view: {has:?}"
    );
}

/// The window goes while the unit is still making its view: the open fails, and that is all the
/// app hears of it.
fn a_window_closed_while_the_editor_opens_fails_the_open_alone() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let (_window, view) = window(false);
    view.ivars().closes_window_on_add.set(true);
    let mut editor = loaded.plugin.editor().expect("an editor");
    let answer = drive(&mut editor.open_in(&*view, 1.0));
    turn_for(Duration::from_millis(500));
    let mut told = Vec::new();
    notices(&mut loaded.reports, &mut told);
    // The window closes before the unit has made its view, so the open fails. One that answers
    // `Ok` here is wrong unless `EditorClosed` follows; what follows it is said.
    let error = match answer {
        Err(error) => error,
        Ok(size) => panic!("its window is gone, and the open answers {size:?}, then {told:?}"),
    };
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    assert!(!told.contains(&Notice::EditorClosed), "{told:?}");
    assert_eq!(view.subviews().count(), 0);
}

/// Every view under `view`.
fn under(view: &NSView) -> Vec<Retained<NSView>> {
    let subviews = view.subviews();
    (0..subviews.count())
        .map(|index| subviews.objectAtIndex(index))
        .flat_map(|sub| {
            let mut views = under(&sub);
            views.insert(0, sub);
            views
        })
        .collect()
}

/// What the runtime says of who observes `view`.
fn observers(view: &NSView) -> String {
    // SAFETY: `observationInfo` gives null or an object of the runtime's, whose description is a
    // string.
    unsafe {
        let info: *mut c_void = msg_send![view, observationInfo];
        match info.cast::<AnyObject>().as_ref() {
            Some(info) => {
                let text: Retained<NSString> = msg_send![info, description];
                text.to_string()
            }
            None => "nobody".to_owned(),
        }
    }
}

/// A unit's view code runs in the unit's process: what is here is the system's.
fn every_view_of_the_units_is_of_a_class_of_the_systems() {
    application();
    let server = server();
    for unit in [equalizer(), super::delay()] {
        let mut loading = load_in_app(&server.connector(), unit, &host(), Timeouts::new());
        let mut loaded = drive(&mut loading).expect("loads");
        let (_window, view) = window(false);
        open(&mut loaded, &view);
        let views = under(&the_container(&view));
        assert!(!views.is_empty());
        for view in views {
            let mut class = view.class();
            // An object somebody observes by key and value is of a subclass that the runtime
            // makes for that, which is in no image. The class observed is the one above it. Who
            // observes is printed: tutti-au observes the unit's view controller, not this view.
            while class.name().to_bytes().starts_with(b"NSKVONotifying_") {
                println!("{class:?} is observed by: {}", observers(&view));
                class = class.superclass().expect("the observed class");
            }
            // SAFETY: a class of the runtime's; the name it gives lives as long as the image.
            let image = unsafe {
                let name = objc2::ffi::class_getImageName(class);
                assert!(!name.is_null(), "{class:?}");
                CStr::from_ptr(name).to_string_lossy().into_owned()
            };
            println!("{class:?}: {image}");
            assert!(image.starts_with("/System/"), "{class:?}: {image}");
        }
        drive(&mut loaded.plugin.editor().expect("an editor").close()).expect("closes");
    }
}

fn the_keyboard_goes_back_when_the_editor_closes() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let (window, view) = window(false);
    assert!(window.makeFirstResponder(Some(&view)));
    open(&mut loaded, &view);
    let taken = under(&the_container(&view))
        .iter()
        .any(|unit| unit.acceptsFirstResponder() && window.makeFirstResponder(Some(unit)));
    assert!(taken, "no view of the unit's takes the keyboard");
    drive(&mut loaded.plugin.editor().expect("an editor").close()).expect("closes");
    let has = window.firstResponder().expect("one has it");
    let view: &NSView = &view;
    assert!(
        std::ptr::addr_eq(&*has, view),
        "the app's view has it again: {has:?}"
    );
}

/// The process of Apple's that hosts the unit loaded since `before` was looked at.
///
/// These trials run alone (`.config/nextest.toml`), so that what is new is this trial's. Among
/// what is new, what the system lists as a service of this program's is taken, where it lists one.
fn units_process(before: &BTreeSet<u32>) -> Vec<u32> {
    let new: Vec<u32> = hosting_processes().difference(before).copied().collect();
    let domain = format!("pid/{}", std::process::id());
    let services = said_by("launchctl", &["print", &domain]);
    let ours: Vec<u32> = new
        .iter()
        .copied()
        .filter(|id| {
            services
                .lines()
                .any(|line| line.split_whitespace().any(|word| word == id.to_string()))
        })
        .collect();
    println!("hosting before: {before:?}; new: {new:?}; services of this program: {ours:?}");
    for id in &new {
        println!("{}", process(*id));
    }
    if ours.is_empty() {
        println!("launchctl print {domain}:\n{services}");
        new
    } else {
        ours
    }
}

fn said_by(program: &str, arguments: &[&str]) -> String {
    match Command::new(program).args(arguments).output() {
        Ok(output) => {
            let said = [output.stdout, output.stderr].concat();
            String::from_utf8_lossy(&said).into_owned()
        }
        Err(error) => format!("{program}: {error}"),
    }
}

fn process(id: u32) -> String {
    said_by(
        "ps",
        &["-o", "pid=,ppid=,lstart=,command=", "-p", &id.to_string()],
    )
}

/// Loads the equalizer with its editor open, in a window of its own or in a view of the app's,
/// and ends the process that came to host it.
fn with_a_killed_unit(while_playing: bool, is_in_window: bool) {
    application();
    let server = server();
    let before = hosting_processes();
    let mut loading = load_in_app(&server.connector(), equalizer(), &host(), Timeouts::new());
    let Loaded {
        server: _client,
        mut plugin,
        mut reports,
        ports,
    } = drive(&mut loading).expect("loads");
    // Taken by the activation, for the unit that plays.
    let mut idle = None;
    let hosts = units_process(&before);
    assert!(
        !hosts.is_empty(),
        "no process of Apple's came to host the unit"
    );
    let (_window, view) = window(false);

    let mut halves = None;
    if while_playing {
        let layout = tutti_plugin_client::Layout::default_for(&ports);
        let block = tutti_plugin_client::tutti_buffers::MaxBlock::new(
            tutti_plugin_client::tutti_units::Samples::new(super::FRAMES),
        )
        .expect("a block size");
        let setup = tutti_plugin_client::Setup::new(
            tutti_plugin_client::tutti_units::SampleRate::HZ_48000,
            block,
            layout,
        );
        let (mut controller, mut processor) =
            drive(&mut plugin.activate::<f32>(setup)).expect("activates");
        render(&mut processor).expect("a block");
        let mut editor = controller.editor().expect("an editor");
        if is_in_window {
            drive(&mut editor.open_window(TITLE)).expect("opens");
        } else {
            drive(&mut editor.open_in(&*view, 1.0)).expect("opens");
        }
        halves = Some((controller, processor));
    } else {
        let mut editor = plugin.editor().expect("an editor");
        if is_in_window {
            drive(&mut editor.open_window(TITLE)).expect("opens");
        } else {
            drive(&mut editor.open_in(&*view, 1.0)).expect("opens");
        }
        idle = Some(plugin);
    }
    let mut told = Vec::new();
    notices(&mut reports, &mut told);
    told.clear();

    for id in hosts {
        let said = said_by("kill", &["-9", &id.to_string()]);
        println!("kill -9 {id}: {said}");
        // One that is gone by itself was not the unit's: the trial goes on, and the log says so.
        let left = process(id);
        assert!(
            said.is_empty() || left.trim().is_empty(),
            "kill {id}: {said}; {left}"
        );
    }
    let killed = Instant::now();
    let reload = Notice::Restart(RestartReasons::RELOAD);
    let halves = RefCell::new(halves);
    turn_until("the app is told to load it again", || {
        if let Some((_, processor)) = halves.borrow_mut().as_mut() {
            let _ = render(processor);
        }
        notices(&mut reports, &mut told);
        told.contains(&reload)
    });
    println!("told after {:?}", killed.elapsed());
    // As soon as it is told, and so before the system's own notice when a block said it.
    let (_other, again) = window(false);
    let mut halves = halves.into_inner();
    let mut editor = match &mut halves {
        Some((controller, _)) => controller.editor(),
        None => idle.as_mut().expect("the plugin").editor(),
    }
    .expect("an editor");
    let error = drive(&mut editor.open_in(&*again, 1.0)).expect_err("its process ended");
    assert_eq!(error.kind(), ErrorKind::Gone);
    assert_eq!(again.subviews().count(), 0);
    open_and_close(&mut load(&server.connector())).expect("a reload opens");
    // A block that fails says it at once; with none, the system does, some ten seconds after.
    if while_playing {
        assert!(
            killed.elapsed() < Duration::from_secs(5),
            "the block said it"
        );
    }
    let closed = told.iter().position(|n| *n == Notice::EditorClosed);
    let asked = told.iter().position(|n| *n == reload);
    assert!(
        closed.is_some() && closed < asked,
        "the editor closes first: {told:?}"
    );
    assert_eq!(view.subviews().count(), 0);
    assert!(panels().is_empty(), "the window is still there");

    // The system tells of the end itself some ten seconds after it: that says nothing more.
    let until = Instant::now() + Duration::from_secs(15);
    while Instant::now() < until {
        turn(default_mode(), Duration::from_millis(50));
    }
    notices(&mut reports, &mut told);
    let times = |notice: &Notice| told.iter().filter(|n| *n == notice).count();
    assert_eq!(
        (times(&Notice::EditorClosed), times(&reload)),
        (1, 1),
        "{told:?}"
    );
    assert!(Instant::now() - killed < LONG);
}

fn a_unit_that_ends_while_it_plays_closes_its_editor_and_asks_for_a_reload() {
    with_a_killed_unit(true, false);
}

fn a_unit_that_ends_while_it_is_idle_closes_its_editor_and_asks_for_a_reload() {
    with_a_killed_unit(false, false);
}

/// A plugin that never makes its view cannot be had from Apple's units, so the limit is put at
/// nothing: the unit is asked and has not answered at the first look.
fn an_open_the_plugin_does_not_make_in_time_fails_and_can_be_asked_again() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let (_window, view) = window(false);
    set_in_app_open_limit(Some(Duration::ZERO));
    let answer = drive(
        &mut loaded
            .plugin
            .editor()
            .expect("an editor")
            .open_in(&*view, 1.0),
    );
    set_in_app_open_limit(None);
    let error = answer.expect_err("past its limit");
    assert_eq!(error.kind(), ErrorKind::TimedOut, "{error}");
    println!("{error}");
    assert_eq!(view.subviews().count(), 0);
    let mut told = Vec::new();
    notices(&mut loaded.reports, &mut told);
    assert!(!told.contains(&Notice::EditorClosed), "{told:?}");
    open(&mut loaded, &view);
    drive(&mut loaded.plugin.editor().expect("an editor").close()).expect("closes");
}

/// How many opens a trial of many makes: `usual`, or what `TUTTI_IN_APP_OPENS` says.
fn open_count(usual: usize) -> usize {
    std::env::var("TUTTI_IN_APP_OPENS")
        .ok()
        .and_then(|count| count.parse().ok())
        .unwrap_or(usual)
}

/// Opens the editor of `loaded` in a view of its own and closes it; why it did not open.
fn open_and_close(loaded: &mut Loaded) -> Result<(), String> {
    autoreleasepool(|_| {
        let (_window, view) = window(false);
        let began = Instant::now();
        let answer = drive(
            &mut loaded
                .plugin
                .editor()
                .expect("an editor")
                .open_in(&*view, 1.0),
        );
        say_a_slow_open(began);
        let size = answer.map_err(|error| error.to_string())?;
        // Closed also when it shows nothing, for the next open.
        let shown = shows_the_units_view(&view, size);
        drive(&mut loaded.plugin.editor().expect("an editor").close()).expect("closes");
        shown
    })
}

/// One open in some tens was once not answered: enough of them to see it.
fn an_editor_opens_again_and_again() {
    application();
    let server = server();
    let mut loaded = load(&server.connector());
    let count = open_count(40);
    let failed: Vec<String> = (0..count)
        .filter_map(|at| {
            let why = open_and_close(&mut loaded).err()?;
            println!("open {at} failed: {why}");
            Some(why)
        })
        .collect();
    println!("opens failed: {} of {count}", failed.len());
    assert!(failed.is_empty(), "{} of {count}: {failed:?}", failed.len());
}

/// Set for this program run again as one of the processes that open editors at once, to the
/// number of its opens.
pub(super) const OPENER: &str = "TUTTI_IN_APP_OPENER";

/// The app that opens `count` editors, each of a unit just loaded, and ends.
pub(super) fn open_as_child(count: &str) -> ! {
    super::name_trial("one of the processes that open at once");
    super::say_which_trial_panics();
    application();
    let server = server();
    let count: usize = count.parse().expect("a number");
    let mut failed = 0;
    for at in 0..count {
        let mut loaded = load(&server.connector());
        // And twice more, for what a first open had to cure to show again.
        if let Err(why) = (0..3).try_for_each(|_| open_and_close(&mut loaded)) {
            println!("open {at} failed: {why}");
            failed += 1;
        }
    }
    println!("opens failed: {failed} of {count}");
    std::process::exit(i32::from(failed > 0));
}

/// Six apps ask Apple for views at the same time.
fn editors_open_in_processes_at_once() {
    let count = open_count(10).to_string();
    let apps: Vec<_> = (0..6)
        .map(|_| {
            let mut app = Command::new(std::env::current_exe().expect("this program"));
            app.env(OPENER, &count);
            std::thread::spawn(move || app.output().expect("runs"))
        })
        .collect();
    let mut failed = 0;
    for (number, app) in apps.into_iter().enumerate() {
        let output = app.join().expect("waits");
        println!(
            "app {number}: {}\n{}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        failed += usize::from(!output.status.success());
    }
    assert_eq!(failed, 0, "apps with an open that failed");
}

pub(super) fn trials() -> Vec<Trial> {
    macro_rules! trials {
        ($($test:ident),* $(,)?) => {
            vec![$(Trial::test(stringify!($test), || {
                super::name_trial(stringify!($test));
                autoreleasepool(|_| $test());
                Ok(())
            })),*]
        };
    }
    trials![
        an_editor_opens_at_the_top_left_of_the_apps_view_and_closes,
        the_server_in_the_app_takes_no_view_out_of_a_window,
        an_editor_opens_in_a_window_of_the_apps_process_and_closes,
        the_window_of_an_app_with_a_dock_icon_floats_over_its_own,
        a_window_the_user_closes_is_told_once,
        a_closing_window_gives_the_keyboard_to_the_one_that_had_it_last,
        escape_does_not_close_the_window,
        a_window_is_not_counted_as_the_apps_last_one,
        a_window_is_not_listed_in_the_windows_menu,
        an_open_of_a_window_on_its_way_is_called_off,
        a_unit_that_ends_while_its_window_opens_leaves_none,
        an_editor_needs_the_apps_application,
        a_window_the_app_resizes_does_not_grow_the_units_view,
        a_view_is_the_same_in_a_window_and_in_a_view_of_the_apps,
        a_window_goes_with_its_plugin_its_controller_and_the_server,
        a_unit_that_ends_while_it_plays_closes_its_window,
        a_unit_that_ends_while_it_is_idle_closes_its_window,
        a_server_of_its_own_puts_no_editor_into_a_view,
        the_editor_goes_with_its_plugin_its_controller_and_the_server,
        a_window_the_app_closes_closes_the_editor,
        a_view_moved_to_another_window_takes_the_editor_with_it,
        a_view_taken_out_of_its_window_and_put_back_keeps_its_editor,
        a_window_closed_while_the_editor_opens_fails_the_open_alone,
        a_close_on_its_way_lets_go_of_the_apps_view,
        an_editor_closed_and_opened_again_is_the_same_view,
        an_editor_opens_again_while_blocks_render,
        a_plugin_dropped_leaves_no_view_of_its_units,
        an_editor_opens_after_a_state_is_restored_while_it_is_hidden,
        a_unit_that_ends_while_its_editor_is_hidden_is_not_shown_again,
        the_editor_stays_at_the_top_left_of_a_view_that_is_resized,
        a_size_the_unit_takes_is_followed,
        a_resize_leaves_the_container_as_large_as_the_units_view,
        the_keyboard_is_left_alone_when_the_editor_does_not_have_it,
        a_view_is_taken_on_the_main_thread_alone,
        the_app_may_let_its_view_go_before_the_open_is_served,
        the_apps_view_is_let_go_of,
        every_view_of_the_units_is_of_a_class_of_the_systems,
        the_keyboard_goes_back_when_the_editor_closes,
        a_unit_that_ends_while_it_plays_closes_its_editor_and_asks_for_a_reload,
        a_unit_that_ends_while_it_is_idle_closes_its_editor_and_asks_for_a_reload,
        an_open_the_plugin_does_not_make_in_time_fails_and_can_be_asked_again,
        an_editor_opens_again_and_again,
        editors_open_in_processes_at_once,
    ]
}
