//! The process that plugins run in, when an app keeps them out of its own process.
//!
//! A *plugin server* loads and plays plugins for the app that started it. A plugin that crashes or
//! hangs then takes this process with it and leaves the app running.
//!
//! Most apps need nothing from this crate. Use
//! [`tutti-plugin`](https://github.com/tutti-audio/tutti-plugin), whose `ChildProgram::init` makes
//! the app its own server program. `tutti-plugin-client` is what starts a server and speaks to it.
//!
//! # Examples
//!
//! An app that ships a server program of its own calls [`run`] from its `main`:
//!
//! ```no_run
//! use std::process::ExitCode;
//!
//! fn main() -> ExitCode {
//!     // First, before anything reads the standard input.
//!     tutti_plugin_server::run().into()
//! }
//! ```
//!
//! The package's executable is that call alone. The client writes the handles of its channel as one
//! line on the server's standard input, so a server started by hand has no such line and ends with
//! a failure. The server must be built from the same revision as the client.
//!
//! # Threads
//!
//! The thread that calls [`run`] is the plugins' *main thread*. Every plugin is loaded, used and
//! closed on it, by `tutti-plugin-host`, and every plugin's `RunLoop` (its timers and file
//! descriptors) is driven from it, with no call from the app.
//!
//! One thread, `tp-server-read`, reads the channel into a queue, so that the client's writes never
//! wait for a plugin.
//!
//! Each active plugin has an *audio thread* of its own, `tp-audio-<instance>`. It takes its blocks
//! of audio from shared memory and runs them, at [real-time priority](#real-time-priority) where
//! the system grants it. A plugin that hangs in a block holds up its own thread alone.
//!
//! The channel ends when the client drops the server or its process dies. `tp-server-read` then
//! gives the main thread 2 seconds to finish, and ends the process, also with a plugin hung in a
//! call.
//!
//! # Real-time priority
//!
//! Real-time priority lets an audio thread run before ordinary work, so that the sound does not
//! drop out.
//!
//! - On macOS, the system is told how long the longest block of the activation lasts, and schedules
//!   the thread so that it is done within that time.
//! - On Windows, the thread is registered with the multimedia scheduler as "Pro Audio".
//! - On Linux, the system grants it when the user has an `rtprio` limit of 70 or more, or the
//!   server has `CAP_SYS_NICE`.
//!
//! When Linux refuses and the server is built with the `rtkit` feature (on by default), the server
//! asks the RealtimeKit system service over D-Bus, and waits 1 second for it at most. If that gives
//! no priority either, the plugin runs without it, and the client's `Controller::realtime_error`
//! says what each answered. Other systems have no RealtimeKit, and the feature does nothing on
//! them.
//!
//! ## RealtimeKit's terms
//!
//! It asks the process to limit how long a real-time thread may run without pausing
//! (`RLIMIT_RTTIME`), to 0.2 s by default. The server sets that limit, for the whole process, once
//! it has found the service, and lowers no limit that is already lower.
//!
//! A plugin that runs longer than that on an audio thread without pausing has the kernel end the
//! server. Every plugin in it ends with it, and the client sees a server that ended.
//!
//! By default it gives a priority of 20 at most. One user gets 25 real-time threads in 15
//! processes, and 25 requests in 20 seconds, shared with other programs such as the sound server.
//! Each active plugin takes one thread and one request. A plugin past a limit runs without
//! priority, and the server does not ask again for it until its next activation.
//!
//! It usually refuses a session that is not at the computer, such as one over SSH.
//!
//! ## Doing without it
//!
//! To turn it off, build without the feature (`default-features = false`).
//!
//! To give your user the priority from the system instead, so that RealtimeKit is not asked, allow
//! an `rtprio` of 70 or more. One way is the line `@audio - rtprio 70` in a file in
//! `/etc/security/limits.d/`, with the user in the `audio` group. Then log in again.
//!
//! # Platform-specific behavior
//!
//! Between requests the main thread waits as each system has a main thread wait:
//!
//! - on Linux in `poll`, over the plugins' descriptors and until their next timer
//! - on Windows in `MsgWaitForMultipleObjectsEx`, dispatching the window messages, on a thread set
//!   up for OLE
//! - on macOS in the thread's `CFRunLoop`, where the plugins' own sources and timers and the main
//!   dispatch queue run
//!
//! A plugin's *editor* (its window) opens in a window the server makes and runs on the main thread
//! (see `tutti_plugin_client::Editor`). It is a window of its own, or, on X11 and Windows, one
//! inside a window of the app's.
//!
//! The windows are made on X11 over a connection of the server's own, on Windows with the thread's
//! messages, and on macOS with an `NSApplication`. Each is set up for the first window, so a server
//! without a display loads and runs plugins as one with it.
//!
//! On macOS a window of the server's own floats above the windows at the normal level while the
//! app is in front, and is off the screen while it is not. The app is the process that started the
//! server. In front for it are the app and the processes it or the server started, so that a click
//! in one server's window hides no window of another's. This is done only for an app of the regular
//! activation policy (one with a Dock icon): the window of any other is an ordinary one, as it could
//! be hidden with no way for the user to bring it back.
//!
//! A window the plugin opens at the normal level, a dialog or a list it draws, floats with the
//! server's. While the app is behind, such a window stays on
//! the screen, behind the other app's windows. A click
//! in an editor gives the server's process the keyboard, so the app's shortcuts do not work until a
//! window of the app's is clicked. The server asks the system which process started the one in
//! front; where that is refused, as a sandbox may, another server's window counts as another app's.
//!
//! # ARA
//!
//! ARA (Audio Random Access) is for plugins that work on a whole recording, such as pitch editors.
//! With the `ara` feature the server answers the client's ARA calls; the client's crate docs are
//! the guide. A server built without the feature answers that it was.
//!
//! The factory, the initializations and the document controllers are objects of the main thread, as
//! the plugins are. Every ARA request waits until no plugin is on the stack, so none of them runs
//! inside a plugin's modal loop.
//!
//! The ARA header's teardown order is kept whatever order the client releases things in. A request
//! that is out of order (an id that names nothing, a call outside its edit cycle, an end with no
//! cycle) is answered with an error. One that cannot be read ends the server.
//!
//! The app's audio stays in the app. A plugin's thread that reads it takes one of the exchanges its
//! document was made with, waiting while all are busy. It asks the client and waits with no
//! deadline, which ends with the answer or with the client. A read longer than a slot of the
//! exchange is made in parts, and a destroyed reader's call returns when the client has dropped the
//! app's.
//!
//! The head and tail time of every playback region (how much earlier and later than the region its
//! sound starts and ends) is asked of the plugin on the main thread after each edit cycle, and of
//! those it reports changed, and sent to the client.
//!
//! # Crate features
//!
//! - `clap`, `vst3`: the plugin formats, forwarded to `tutti-plugin-host`. Neither is on by
//!   default, and you need at least one.
//! - `au` (off by default): Audio Units, on macOS. It does nothing on other systems.
//! - `ara` (off by default): ARA, above.
//! - `rtkit` (on by default): on Linux, RealtimeKit, above.

#![deny(unsafe_code)]

mod audio;
mod inbox;
#[allow(unsafe_code, reason = "the OS calls, which are all in this module")]
mod os;
mod plugins;

use std::io;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

use tutti_ipc_channel::{HandleReceiver, Handles, open};
use tutti_plugin_host::web_time::Instant;
use tutti_plugin_host::{Editor, EditorSize};
use tutti_plugin_wire::MAX_MESSAGE;
use tutti_rt_main_thread::MainThreadMarker;

use crate::inbox::{DrainKind, Event, Inbox};
use crate::os::{MainLoop, Served, Waker, WindowId, Woken};
use crate::plugins::Plugins;

/// How long the main thread has to finish once the client is gone.
const GRACE: Duration = Duration::from_secs(2);

/// Returns whether a client started this process to be its server.
///
/// An app that is its own server program asks this first in `main`, and calls [`run`] if so.
///
/// # Examples
///
/// ```no_run
/// use std::process::ExitCode;
///
/// fn main() -> ExitCode {
///     if tutti_plugin_server::started_as_server() {
///         return tutti_plugin_server::run().into();
///     }
///     // The app itself.
///     ExitCode::SUCCESS
/// }
/// ```
pub fn started_as_server() -> bool {
    std::env::args_os()
        .nth(1)
        .is_some_and(|first| first == tutti_plugin_wire::SERVER_FLAG)
}

/// Serves the client that started this process, until the client is gone.
///
/// Call it on the process's main thread, first: it takes the channel's handles from the standard
/// input before anything else runs.
///
/// It returns the code the process is to end with. That is 0 when the client is gone, and 1 when no
/// client started this process, when it is called off the main thread, when the server cannot be
/// set up, or when a message cannot be read.
///
/// # Examples
///
/// ```no_run
/// use std::process::ExitCode;
///
/// fn main() -> ExitCode {
///     tutti_plugin_server::run().into()
/// }
/// ```
pub fn run() -> u8 {
    let mut line = String::new();
    if io::stdin().read_line(&mut line).is_err() {
        return 1;
    }
    let Ok(handles) = line.trim().parse::<Handles>() else {
        return 1;
    };
    let Ok((sender, receiver)) = open(handles, MAX_MESSAGE) else {
        return 1;
    };
    let Some(main) = MainThreadMarker::new() else {
        return 1;
    };
    tutti_plugin_child::suppress_error_ui();

    let Ok((mut main_loop, waker)) = MainLoop::new() else {
        return 1;
    };
    let (queue, events) = mpsc::channel();
    let mut plugins = Plugins::new(main, sender, waker.clone());
    let audio = plugins.ara_audio_ends();
    let reader = thread::Builder::new()
        .name("tp-server-read".to_owned())
        .spawn(move || {
            let ended = move || audio.end();
            read(receiver, &queue, &waker, ended);
        });
    if reader.is_err() || !plugins.send_hello() {
        return 1;
    }
    let mut server = Server {
        inbox: Inbox::new(events),
        plugins,
        ended: None,
    };
    loop {
        if let Some(code) = os::pool(|| server.pass(&mut main_loop)) {
            return code;
        }
    }
}

struct Server {
    inbox: Inbox,
    plugins: Plugins,
    /// How the process is to end, once a turn has found that it is.
    ended: Option<u8>,
}

impl Server {
    /// Takes one request, what was raised and what happened to the windows; true when there was
    /// anything, or may be more.
    fn take(&mut self, drain_kind: DrainKind) -> bool {
        let asked = match self.inbox.next(drain_kind) {
            Some(Event::Message(message, handles)) => {
                if !self.plugins.request(&message, handles) {
                    self.ended = Some(1);
                }
                true
            }
            Some(Event::End) => {
                self.ended = Some(0);
                true
            }
            None => false,
        };
        if self.ended.is_some() {
            return true;
        }
        let attended = self.plugins.handle_wakes();
        let more = self.plugins.windows();
        asked || attended || more
    }

    /// One pass of the main loop; how the process ends, when it is to.
    fn pass(&mut self, main_loop: &mut MainLoop) -> Option<u8> {
        // One request and one look at what was raised a pass, then every plugin's run loop: neither starves the other.
        // With more that may be waiting, the wait only looks. No plugin is on the stack here: what waited to end is
        // done first, and again after the take, for what that brought.
        self.plugins.finish();
        let more = self.take(DrainKind::FullPass);
        if self.ended.is_some() {
            return self.ended;
        }
        self.plugins.finish();
        let (watch, deadline) = self.plugins.waits();
        let until = if more { Some(Instant::now()) } else { deadline };
        // The main thread's one wait. The reader, a wake and an audio thread each wake it after they leave what it
        // looks at, and a wake before this is not lost.
        let woken = main_loop.wait(until, &watch, self);
        self.plugins.serve(woken);
        self.ended
    }
}

/// What the server does while the OS keeps the main thread in a loop of its own, inside a wait. Nothing here ends
/// anything, as [`Served`] says.
impl Served for Server {
    fn turn(&mut self) {
        if self.ended.is_none() {
            Editor::defer_destroy(|| {
                self.take(DrainKind::RunLoopTurn);
                // The loop may have called any plugin, and what one raises on this thread runs no wake.
                self.plugins.serve(Woken {
                    ready: Vec::new(),
                    called: true,
                });
            });
        }
    }

    fn event(&mut self, window: WindowId, event: os::Event) -> bool {
        Editor::defer_destroy(|| self.plugins.event(window, event))
    }

    fn sizing(&mut self, window: WindowId, size: EditorSize) -> EditorSize {
        self.plugins.sizing(window, size)
    }
}

/// Reads the channel into `queue` until it ends; then runs `ended`, which ends what waits on the
/// client.
fn read(mut channel: HandleReceiver, queue: &Sender<Event>, main: &Waker, ended: impl FnOnce()) {
    loop {
        let mut message = Vec::new();
        let Ok(handles) = channel.recv(&mut message) else {
            break;
        };
        if queue.send(Event::Message(message, handles)).is_err() {
            return;
        }
        main.wake();
    }
    // Before the main thread hears of it: it may be waiting on the client itself.
    ended();
    if queue.send(Event::End).is_ok() {
        main.wake();
        thread::sleep(GRACE);
        // The main thread is still in a plugin.
        os::exit_now(1);
    }
}
