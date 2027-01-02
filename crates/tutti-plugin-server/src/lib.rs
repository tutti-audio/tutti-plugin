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
//! be hidden with no way for the user to bring it back. An app that was a regular one before, and
//! is not now, still has them float while it is in front.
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
//! # In your app
//!
//! With the `in-app` feature the server also runs on an app's own main thread, on macOS, for Audio
//! Units alone: a unit renders in a process of Apple's, and what a plugin makes for a window is
//! then made in the app. It needs no server program. `InAppServer` says
//! what it asks of the app.
//!
//! # Crate features
//!
//! - `clap`, `vst3`: the plugin formats, forwarded to `tutti-plugin-host`. Neither is on by
//!   default, and you need at least one.
//! - `au` (off by default): Audio Units, on macOS. It does nothing on other systems.
//! - `ara` (off by default): ARA, above.
//! - `in-app` (off by default): the server in your app, above. It turns `au` on.
//! - `rtkit` (on by default): on Linux, RealtimeKit, above.

#![deny(unsafe_code)]

mod audio;
#[cfg(feature = "in-app")]
mod in_app;
mod inbox;
#[allow(unsafe_code, reason = "the OS calls, which are all in this module")]
mod os;
mod plugins;
mod process;
mod server;

#[cfg(feature = "in-app")]
pub use in_app::InAppServer;
#[cfg(all(feature = "in-app", target_os = "macos"))]
#[doc(hidden)]
pub use in_app::set_in_app_open_limit;
pub use process::{run, started_as_server};
#[cfg(feature = "in-app")]
pub use tutti_plugin_client::InAppConnector;
#[cfg(feature = "in-app")]
pub use tutti_plugin_host::MainThreadMarker;
