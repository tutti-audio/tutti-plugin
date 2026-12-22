//! The process plugins run in for `tutti-plugin-client`: [`run`] is all of it, and the package's executable calls it.
//!
//! An app that ships a server of its own calls [`run`] from its `main`. The client starts the executable and speaks to
//! it over a channel whose handles it writes as one line on the standard input; a server started by hand has no such
//! line and ends with a failure.
//!
//! # Threads
//!
//! The thread that calls [`run`] is the plugins' main thread: every plugin is loaded, used and closed on it, by
//! `tutti-plugin-host`. One more thread, `tp-server-read`, reads the channel into a queue, so that the client's writes
//! never wait for a plugin. When the channel ends (the client dropped the server, or its process died), that thread
//! gives the main thread 2 seconds to finish and then ends the process, also with a plugin hung in a call.
//!
//! # Features
//!
//! `clap` and `vst3`, forwarded to `tutti-plugin-host`: no default, at least one.

#![forbid(unsafe_code)]

mod plugins;

use std::io;
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use tutti_ipc_channel::{HandleReceiver, Handles, open};
use tutti_plugin_client::InstanceId;
use tutti_plugin_client::wire::MAX_MESSAGE;
use tutti_rt_main_thread::MainThreadMarker;

use crate::plugins::Plugins;

/// How long the main thread has to finish once the client is gone.
const GRACE: Duration = Duration::from_secs(2);

/// What the main thread waits for.
enum Event {
    /// A request of the client's.
    Message(Vec<u8>),
    /// A plugin raised its host's wake.
    Wake(InstanceId),
    /// The client is gone.
    End,
}

/// Serves the client that started this process, until the client is gone. Call it on the process's main thread, first:
/// it takes the channel's handles from the standard input before anything else runs.
///
/// It returns a failure for a process that no client started, or when called off the main thread.
pub fn run() -> ExitCode {
    let mut line = String::new();
    if io::stdin().read_line(&mut line).is_err() {
        return ExitCode::FAILURE;
    }
    let Ok(handles) = line.trim().parse::<Handles>() else {
        return ExitCode::FAILURE;
    };
    let Ok((sender, receiver)) = open(handles, MAX_MESSAGE) else {
        return ExitCode::FAILURE;
    };
    let Some(main) = MainThreadMarker::new() else {
        return ExitCode::FAILURE;
    };
    tutti_plugin_child::suppress_error_ui();

    let (queue, events) = mpsc::channel();
    let mut plugins = Plugins::new(main, sender, queue.clone());
    let reader = thread::Builder::new()
        .name("tp-server-read".to_owned())
        .spawn(move || read(receiver, &queue));
    if reader.is_err() || !plugins.greet() {
        return ExitCode::FAILURE;
    }
    loop {
        match wait(&events) {
            Event::Message(message) => {
                if !plugins.request(&message) {
                    return ExitCode::FAILURE;
                }
            }
            Event::Wake(plugin) => plugins.notices(plugin),
            Event::End => return ExitCode::SUCCESS,
        }
    }
}

/// The main thread's one wait.
fn wait(events: &Receiver<Event>) -> Event {
    events.recv().unwrap_or(Event::End)
}

fn read(mut channel: HandleReceiver, queue: &Sender<Event>) {
    loop {
        let mut message = Vec::new();
        if channel.recv(&mut message).is_err() {
            break;
        }
        if queue.send(Event::Message(message)).is_err() {
            return;
        }
    }
    if queue.send(Event::End).is_ok() {
        thread::sleep(GRACE);
        // The main thread is still in a plugin.
        tutti_plugin_child::exit_now(1);
    }
}
