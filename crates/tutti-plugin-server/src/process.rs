//! The front that is a program of its own: a client starts it, its handles come on the standard
//! input, its main thread is the plugins', and it ends with the process.

use std::io;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use tutti_ipc_channel::{Handles, open};
use tutti_plugin_wire::MAX_MESSAGE;
use tutti_rt_main_thread::MainThreadMarker;

use crate::audio::OnAudioPanic;
use crate::os::{self, MainLoop};
use crate::plugins::{Editors, Fronted, Loads, Outbox, Plugins};
use crate::server::{self, Server};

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
    // An audio thread's own panic would leave the main thread waiting for its processor for ever, and the
    // app for its answers, so it ends the process.
    let on_audio_panic: OnAudioPanic = Arc::new(|| os::exit_now(1));
    let fronted = Fronted {
        on_audio_panic,
        loads: Loads::Any,
        editors: Editors::Windows(os::Windows::of_server_program()),
        has_ara: true,
        on_take: None,
    };
    let mut plugins = Plugins::new(main, Outbox::Channel(sender), waker.clone(), fronted);
    let audio = plugins.ara_audio_ends();
    let reader = thread::Builder::new()
        .name("tp-server-read".to_owned())
        .spawn(move || {
            let ended = move || audio.end();
            // Kept open to the end of this thread, through the grace.
            let mut receiver = receiver;
            if server::read(&mut receiver, &queue, &waker, ended) {
                thread::sleep(GRACE);
                // The main thread is still in a plugin.
                os::exit_now(1);
            }
        });
    if reader.is_err() || !plugins.send_hello() {
        return 1;
    }
    let mut server = Server::new(events, plugins);
    loop {
        if let Some(code) = os::pool(|| pass(&mut server, &mut main_loop)) {
            return code;
        }
    }
}

/// One pass of the main loop; how the process ends, when it is to.
fn pass(server: &mut Server, main_loop: &mut MainLoop) -> Option<u8> {
    let wait = match server.before_wait() {
        Ok(wait) => wait,
        Err(code) => return Some(code),
    };
    // The main thread's one wait. The reader, a wake and an audio thread each wake it after they leave what it
    // looks at, and a wake before this is not lost.
    let woken = main_loop.wait(wait.until, &wait.watch, server);
    server.after_wait(woken)
}
