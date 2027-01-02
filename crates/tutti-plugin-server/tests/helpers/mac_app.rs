//! An app on macOS that opens editors in servers and looks at where their windows are, as the
//! window server tells every process: which of them are on the screen, and at what level.
//!
//! `plugin-server-mac-app <what> <server> <format> <file>`, `<what>` being `command-line` (a program
//! with no `NSApplication`) or `gui` (an ordinary app, with a Dock icon). It ends with a failure when
//! a window is not where it should be for the app that is in front, and says what it saw.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::run();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::time::{Duration, Instant};

    use core_foundation_sys::runloop::{CFRunLoopRunInMode, kCFRunLoopDefaultMode};
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationOptions, NSApplicationActivationPolicy, NSEventMask,
        NSRunningApplication, NSWorkspace,
    };
    use objc2_foundation::{
        MainThreadMarker, NSArray, NSDate, NSDefaultRunLoopMode, NSDictionary, NSNumber, NSString,
    };
    use tutti_plugin_client::{Plugin, Server, Timeouts};
    use tutti_plugin_db::{ClapId, ClassUid, PluginId};
    use tutti_plugin_types::{Host, PluginSource};

    const LIMIT: Duration = Duration::from_secs(60);
    /// How long a window has to move, and an app to come to the front.
    const MOVES: Duration = Duration::from_secs(10);

    const NORMAL: i64 = 0;
    const FLOATING: i64 = 3;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        /// An array of a dictionary for each window, which the caller releases.
        fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *mut NSArray<NSDictionary>;
    }

    const ON_SCREEN_ONLY: u32 = 1;

    /// Runs the thread's run loop and takes the application's events, if it has one.
    fn turn(app: Option<&NSApplication>) {
        autoreleasepool(|_| {
            // SAFETY: a mode CoreFoundation defines.
            unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.05, 0) };
            let Some(app) = app else { return };
            let past = NSDate::distantPast();
            // SAFETY: a mode AppKit defines.
            let mode = unsafe { NSDefaultRunLoopMode };
            while let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&past),
                mode,
                true,
            ) {
                app.sendEvent(&event);
            }
        });
    }

    fn number(dictionary: &NSDictionary, key: &str) -> Option<i64> {
        let value: Retained<AnyObject> = dictionary.objectForKey(&NSString::from_str(key))?;
        Some(value.downcast::<NSNumber>().ok()?.longLongValue())
    }

    fn parent_of(id: i64) -> Option<u32> {
        // SAFETY: a plain C struct, for which zeroes are a value.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = i32::try_from(size_of::<libc::proc_bsdinfo>()).ok()?;
        let id = i32::try_from(id).ok()?;
        // SAFETY: `info` has room for the `size` bytes passed.
        let read = unsafe {
            libc::proc_pidinfo(id, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size)
        };
        (read == size).then_some(info.pbi_ppid)
    }

    /// The levels of the windows of width `width` that are on the screen and belong to a process
    /// this one started.
    fn on_screen(width: i64) -> Vec<i64> {
        autoreleasepool(|_| {
            // SAFETY: no window is named, and the array is this caller's to release.
            let windows =
                unsafe { Retained::from_raw(CGWindowListCopyWindowInfo(ON_SCREEN_ONLY, 0)) };
            let windows = windows.expect("the window server answers");
            let mut levels = Vec::new();
            for index in 0..windows.count() {
                let window = windows.objectAtIndex(index);
                let owner = number(&window, "kCGWindowOwnerPID");
                if owner.and_then(parent_of) != Some(std::process::id()) {
                    continue;
                }
                let bounds = window
                    .objectForKey(&NSString::from_str("kCGWindowBounds"))
                    .and_then(|bounds| bounds.downcast::<NSDictionary>().ok());
                if bounds.and_then(|b| number(&b, "Width")) == Some(width) {
                    levels.extend(number(&window, "kCGWindowLayer"));
                }
            }
            levels
        })
    }

    /// Whether this app, or a process it started, is in front.
    fn is_in_front() -> bool {
        autoreleasepool(|_| {
            NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .is_some_and(|front| {
                    let id = front.processIdentifier();
                    u32::try_from(id) == Ok(std::process::id())
                        || parent_of(id.into()) == Some(std::process::id())
                })
        })
    }

    /// Turns the loop until `done`, or until [`MOVES`] has passed; what `done` said last.
    fn until(app: Option<&NSApplication>, mut done: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + MOVES;
        loop {
            turn(app);
            if done() {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
        }
    }

    /// Waits until `windows` editors are where they are to be for who is in front now.
    fn expect(app: &NSApplication, what: &str, width: i64, windows: usize) {
        let mut seen = (false, Vec::new());
        let is_so = until(Some(app), || {
            seen = (is_in_front(), on_screen(width));
            let expected = if seen.0 { windows } else { 0 };
            seen.1.len() == expected && seen.1.iter().all(|&level| level == FLOATING)
        });
        let (in_front, levels) = seen;
        println!("{what}: the app in front: {in_front}, windows on the screen at {levels:?}");
        assert!(is_so, "{what}: in front: {in_front}, levels {levels:?}");
    }

    /// A server with the shared plugin, whose editor is open; the editor's width.
    fn opened(server: &str, id: &PluginId, file: &str) -> (Server, Plugin, i64) {
        let server = Server::spawn(server, Timeouts::new().with_spawn(LIMIT))
            .wait()
            .expect("the server starts");
        let (mut plugin, _) = server
            .load(
                PluginSource::new(file).with_id(id.clone()),
                &Host::new("mac-app", "1.0"),
            )
            .wait()
            .expect("the plugin loads");
        let mut editor = plugin.editor().expect("the plugin has an editor");
        editor
            .open_window("mac-app")
            .wait_timeout(LIMIT)
            .expect("the window opens");
        let width = editor.size().wait_timeout(LIMIT).expect("a size").width;
        (server, plugin, width.into())
    }

    pub(crate) fn run() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let [what, server, format, file] = &args[..] else {
            panic!("<what> <server> <format> <file>");
        };
        let id = match format.as_str() {
            "CLAP" => PluginId::Clap(ClapId::new("tutti.shared".to_owned()).expect("an id")),
            _ => PluginId::Vst3(ClassUid::from(*b"tutti-shared-cmp")),
        };
        match what.as_str() {
            "command-line" => command_line(server, &id, file),
            "gui" => gui(server, &id, file),
            other => panic!("no such app: {other}"),
        }
    }

    /// A program no user can bring to the front has its window shown as any window.
    fn command_line(server: &str, id: &PluginId, file: &str) {
        let (_server, _plugin, width) = opened(server, id, file);
        let mut levels = Vec::new();
        let is_shown = until(None, || {
            levels = on_screen(width);
            levels == [NORMAL]
        });
        println!("command-line: windows on the screen at {levels:?}");
        assert!(is_shown, "{levels:?}");
    }

    fn gui(server: &str, id: &PluginId, file: &str) {
        let mtm = MainThreadMarker::new().expect("the main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        app.finishLaunching();
        // The system has registered the app after a few turns.
        let end = Instant::now() + Duration::from_secs(1);
        until(Some(&app), || Instant::now() >= end);

        // As the system has it: held back while the app is behind.
        let (_server, mut plugin, width) = opened(server, id, file);
        expect(&app, "opened", width, 1);

        // Whether an app is let to the front is the system's to say, on a machine with no user.
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        until(Some(&app), is_in_front);
        expect(&app, "activated", width, 1);

        // Another server's window is in front of this one's process, which keeps the first shown.
        let (_second_server, second, _) = opened(server, id, file);
        expect(&app, "a second server", width, 2);
        drop(second);
        expect(&app, "the second closed", width, 1);

        let finder = NSRunningApplication::runningApplicationsWithBundleIdentifier(
            &NSString::from_str("com.apple.finder"),
        );
        if finder.count() > 0 {
            finder
                .objectAtIndex(0)
                .activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
            until(Some(&app), || !is_in_front());
            expect(&app, "another app", width, 1);
            let mut editor = plugin.editor().expect("an editor");
            assert!(editor.is_open(), "hidden is not closed");
        }
    }
}
