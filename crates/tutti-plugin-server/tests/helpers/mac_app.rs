//! An app on macOS that opens editors in servers and looks at where their windows are, as the
//! window server tells every process: which of them are on the screen, and at what level.
//!
//! `plugin-server-mac-app <what> <server> <format> <file>`, `<what>` being `command-line` (a program
//! with no `NSApplication`) or `gui` (an ordinary app, with a Dock icon). It ends with a failure when
//! a window is not where it should be, and says what it saw; the last line of a run that passed is
//! `passed`. As `gui` it is to be started from an app bundle through `open`, which is what lets it
//! come to the front and brings it back there.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::run();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::process::{self, Command};
    use std::thread;
    use std::time::{Duration, Instant};

    use core_foundation_sys::runloop::{CFRunLoopRunInMode, kCFRunLoopDefaultMode};
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEventMask, NSWorkspace};
    use objc2_foundation::{
        MainThreadMarker, NSArray, NSDate, NSDefaultRunLoopMode, NSDictionary, NSNumber, NSString,
    };
    use tutti_plugin_client::{Plugin, Server, Timeouts};
    use tutti_plugin_db::{ClapId, ClassUid, PluginId};
    use tutti_plugin_types::{Host, PluginSource};

    const LIMIT: Duration = Duration::from_secs(60);
    /// How long a window has to move, and an app to come to the front.
    const MOVES: Duration = Duration::from_secs(10);
    /// A hang guard for the program as an app, which the test that started it cannot kill.
    const LONGEST: Duration = Duration::from_secs(90);

    const NORMAL: i64 = 0;
    const FLOATING: i64 = 3;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        /// An array of a dictionary for each window, which the caller releases.
        fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *mut NSArray<NSDictionary>;
    }

    /// The options of the list: every window, or those on the screen.
    const ALL: u32 = 0;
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

    /// The levels of the windows of width `width` that belong to a process this one started: those
    /// on the screen, or with [`ALL`] every one there is.
    fn levels(option: u32, width: i64) -> Vec<i64> {
        autoreleasepool(|_| {
            // SAFETY: no window is named, and the array is this caller's to release.
            let windows = unsafe { Retained::from_raw(CGWindowListCopyWindowInfo(option, 0)) };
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

    /// Which process is in front, as against this app.
    fn in_front_is() -> String {
        autoreleasepool(|_| {
            let front = NSWorkspace::sharedWorkspace().frontmostApplication();
            match front.map(|front| front.processIdentifier()) {
                Some(id) if u32::try_from(id) == Ok(std::process::id()) => {
                    "in front: the app".to_owned()
                }
                Some(id) if parent_of(id.into()) == Some(std::process::id()) => {
                    format!("in front: the app's child {id}")
                }
                other => format!("in front: {other:?}, not the app's"),
            }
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

    /// Waits until the app is in front or not as `in_front` says, `shown` editors are on the
    /// screen, all floating, and at least `made` editor windows exist, on the screen or not: a
    /// hidden one is told from one that was never made.
    fn expect(
        app: &NSApplication,
        what: &str,
        width: i64,
        in_front: bool,
        shown: usize,
        made: usize,
    ) {
        let mut seen = (false, Vec::new(), 0);
        let is_so = until(Some(app), || {
            seen = (
                is_in_front(),
                levels(ON_SCREEN_ONLY, width),
                levels(ALL, width).len(),
            );
            seen.0 == in_front
                && seen.1.len() == shown
                && seen.1.iter().all(|&level| level == FLOATING)
                && seen.2 >= made
        });
        let said = format!(
            "{what}: the app in front: {}, on the screen at {:?}, {} windows in all",
            seen.0, seen.1, seen.2
        );
        println!("{said}");
        eprintln!(
            "probe {} app: {said}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |at| at.as_millis() % 1_000_000)
        );
        assert!(is_so, "{said}");
    }

    /// Runs `open`, by which the system brings an app to the front.
    fn open(args: &[&str]) {
        let status = Command::new("/usr/bin/open").args(args).status();
        assert!(status.is_ok_and(|status| status.success()), "open {args:?}");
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
        println!("passed");
    }

    /// A program no user can bring to the front has its window shown as any window.
    fn command_line(server: &str, id: &PluginId, file: &str) {
        let (_server, _plugin, width) = opened(server, id, file);
        let mut levels = Vec::new();
        let is_shown = until(None, || {
            levels = self::levels(ON_SCREEN_ONLY, width);
            levels == [NORMAL]
        });
        println!("command-line: windows on the screen at {levels:?}");
        assert!(is_shown, "{levels:?}");
    }

    fn gui(server: &str, id: &PluginId, file: &str) {
        thread::spawn(|| {
            thread::sleep(LONGEST);
            eprintln!("hang guard: the app takes too long");
            process::exit(2);
        });
        let executable = std::env::current_exe().expect("its own path");
        // `<bundle>/Contents/MacOS/<executable>`.
        let bundle = executable.ancestors().nth(3).expect("in a bundle");
        let bundle = bundle.to_str().expect("a path of text");
        let mtm = MainThreadMarker::new().expect("the main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        app.finishLaunching();
        // The system has registered the app after a few turns.
        let end = Instant::now() + Duration::from_secs(1);
        until(Some(&app), || Instant::now() >= end);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        assert!(
            until(Some(&app), is_in_front),
            "the system did not give the app the front: nothing here can be checked"
        );

        let (_server, mut plugin, width) = opened(server, id, file);
        expect(&app, "opened", width, true, 1, 1);

        // With another server's window open, in front where the system lets that process be, this
        // one's stays shown. Which process was in front is said, as the system decides it.
        let (second_server, second, _) = opened(server, id, file);
        expect(&app, "a second server", width, true, 2, 2);
        println!("a second server: {}", in_front_is());
        eprintln!(
            "probe {} app: dropping the second",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |at| at.as_millis() % 1_000_000)
        );
        drop(second);
        drop(second_server);
        eprintln!(
            "probe {} app: dropped; open",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |at| at.as_millis() % 1_000_000)
        );

        open(&[bundle]);
        expect(&app, "the second closed", width, true, 1, 1);

        eprintln!(
            "probe {} app: open Finder",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |at| at.as_millis() % 1_000_000)
        );
        open(&["-a", "Finder"]);
        expect(&app, "another app", width, false, 0, 1);
        let mut editor = plugin.editor().expect("an editor");
        assert!(editor.is_open(), "hidden is not closed");

        open(&[bundle]);
        expect(&app, "back", width, true, 1, 1);
    }
}
