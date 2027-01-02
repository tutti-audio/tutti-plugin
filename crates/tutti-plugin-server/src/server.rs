//! The server of one connection, without the thread it runs on.
//!
//! The thread, and what it means for the server to end, are a *front*'s. The program a client
//! starts is one ([`process`](crate::process)); the app's own main thread and run loop are the other
//! (`in_app`, with the feature of that name).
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
//! The windows are the front's too, and the core has them only when it is given them. On macOS
//! they set the process up as their own: at the first window `application()` sets the activation
//! policy, calls `finishLaunching`, observes which app is in front and adds the timer that gives
//! the server a turn; where a window goes is decided with the process that started this one as the
//! app; and showing a window activates the application. All of that is right for a program that is
//! the server and wrong inside an app, whose front gives none.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// Set from any thread once the connection is dead: nothing more is taken or run from then
    /// on, but for its end.
    stopped: Arc<AtomicBool>,
}

impl Server {
    /// A server for the requests of `events`, which [`read`] queues.
    pub(crate) fn new(events: Receiver<Event>, plugins: Plugins) -> Server {
        Server {
            inbox: Inbox::new(events),
            plugins,
            ended: None,
            stopped: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Takes `stopped` as the mark of a dead connection, which a front that lives on sets from
    /// any thread.
    #[cfg(feature = "in-app")]
    pub(crate) fn stop_at(&mut self, stopped: Arc<AtomicBool>) {
        self.stopped = stopped;
    }

    /// The plugins, for a front that ends a connection itself.
    #[cfg(feature = "in-app")]
    pub(crate) fn plugins(&mut self) -> &mut Plugins {
        &mut self.plugins
    }

    /// Whether the connection is to run nothing more.
    pub(crate) fn is_over(&mut self) -> bool {
        if self.ended.is_none() && self.stopped.load(Ordering::Acquire) {
            self.ended = Some(0);
        }
        self.ended.is_some()
    }

    /// Takes one request, what was raised and what happened to the windows; true when there was
    /// anything, or may be more.
    fn take(&mut self, drain_kind: DrainKind) -> bool {
        if self.is_over() {
            return true;
        }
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
        if self.is_over() {
            return Err(self.ended.unwrap_or_default());
        }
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
        if !self.is_over() {
            self.plugins.serve(woken);
        }
        self.ended
    }
}

impl Server {
    /// A turn while a plugin may be on the stack: takes what ends nothing. True when there was
    /// anything.
    pub(crate) fn turn_under_plugins(&mut self) -> bool {
        if self.is_over() {
            return false;
        }
        Editor::defer_destroy(|| {
            let had = self.take(DrainKind::RunLoopTurn);
            // The loop may have called any plugin, and what one raises on this thread runs no wake.
            self.plugins.serve(Woken {
                ready: Vec::new(),
                called: true,
            });
            had
        })
    }
}

/// What the server does while the OS keeps the main thread in a loop of its own, inside a wait. Nothing here ends
/// anything, as [`Served`] says.
impl Served for Server {
    fn turn(&mut self) {
        self.turn_under_plugins();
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
