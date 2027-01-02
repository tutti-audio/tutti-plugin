//! The server of one connection, without the thread it runs on.
//!
//! The thread, and what it means for the server to end, are a *front*'s. The program a client
//! starts is one ([`process`](crate::process)).
//!
//! A front makes the [`Server`] over its [`Plugins`], runs [`read`] on a thread of its own, and on
//! the plugins' main thread calls [`Server::before_wait`], waits, and calls [`Server::after_wait`],
//! lending the server as [`Served`] to the wait. It also says what follows when an audio thread
//! panics ([`OnAudioPanic`](crate::audio::OnAudioPanic)).
//!
//! On Linux a front is to be a process of its own: the real-time priority that RealtimeKit gives
//! sets `RLIMIT_RTTIME` for the whole process, and an audio thread that runs past it without
//! blocking has the kernel end that process with `SIGXCPU`.
//!
//! On macOS the core still reaches the process's own settings, through `os::Windows`, which is to
//! move to the front: at the first window `application()` sets the activation policy, calls
//! `finishLaunching` and adds the timer that gives the server a turn, and showing a window
//! activates the application.

use std::sync::mpsc::{Receiver, Sender};

use tutti_ipc_channel::HandleReceiver;
use tutti_plugin_host::web_time::Instant;
use tutti_plugin_host::{Editor, EditorSize};
use tutti_plugin_types::InstanceId;

use crate::inbox::{DrainKind, Event, Inbox};
use crate::os::{self, Descriptor, Served, Waker, WindowId, Woken};
use crate::plugins::Plugins;

/// What the main thread is to wait for.
pub(crate) struct Wait {
    /// The plugins' descriptors, and the windows' under `None`.
    pub(crate) watch: Vec<(Option<InstanceId>, Descriptor)>,
    pub(crate) until: Option<Instant>,
}

pub(crate) struct Server {
    inbox: Inbox,
    plugins: Plugins,
    /// Set once a turn has found that the connection is to end: to the code a process of its own
    /// ends with.
    ended: Option<u8>,
}

impl Server {
    /// A server for the requests of `events`, which [`read`] queues.
    pub(crate) fn new(events: Receiver<Event>, plugins: Plugins) -> Server {
        Server {
            inbox: Inbox::new(events),
            plugins,
            ended: None,
        }
    }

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

    /// What the main thread does before it waits: what to wait for, or how the connection ends.
    pub(crate) fn before_wait(&mut self) -> Result<Wait, u8> {
        // One request and one look at what was raised a pass, then every plugin's run loop: neither starves the other.
        // With more that may be waiting, the wait only looks. No plugin is on the stack here: what waited to end is
        // done first, and again after the take, for what that brought.
        self.plugins.finish();
        let more = self.take(DrainKind::FullPass);
        if let Some(code) = self.ended {
            return Err(code);
        }
        self.plugins.finish();
        let (watch, deadline) = self.plugins.waits();
        let until = if more { Some(Instant::now()) } else { deadline };
        Ok(Wait { watch, until })
    }

    /// What the main thread does with what its wait brought; how the connection ends, when it is to.
    pub(crate) fn after_wait(&mut self, woken: Woken<Option<InstanceId>>) -> Option<u8> {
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
/// client, and queues the end. True when the end was queued, for the main thread to act on.
///
/// The channel stays the caller's, so that a client that is still there can write to it until the
/// front is done.
pub(crate) fn read(
    channel: &mut HandleReceiver,
    queue: &Sender<Event>,
    main: &Waker,
    ended: impl FnOnce(),
) -> bool {
    loop {
        let mut message = Vec::new();
        let Ok(handles) = channel.recv(&mut message) else {
            break;
        };
        if queue.send(Event::Message(message, handles)).is_err() {
            return false;
        }
        main.wake();
    }
    // Before the main thread hears of it: it may be waiting on the client itself.
    ended();
    let is_queued = queue.send(Event::End).is_ok();
    if is_queued {
        main.wake();
    }
    is_queued
}
