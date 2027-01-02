//! One connection of the in-app server: the core's [`Server`], its two threads, and its end while
//! the app lives on.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use tutti_ipc_channel::ShutdownHandle;
use tutti_plugin_client::{Offer, Progress};
use tutti_plugin_host::MainThreadMarker;
use tutti_plugin_host::web_time::Instant;
use tutti_plugin_wire::MAX_MESSAGE;

use crate::audio::OnAudioPanic;
use crate::in_app::turns::{Visit, Visited};
use crate::os::{Waker, Woken};
use crate::plugins::{Editors, Fronted, Loads, Outbox, Plugins};
use crate::server::{self, Server};

/// How soon an ended connection that still has something to end is looked at again: a hung block
/// grows old and a panicked thread finishes with no wake of their own.
const CHECK_AGAIN: Duration = Duration::from_millis(50);

/// What ends a connection from outside its turns, also while a turn of it is on the stack.
pub(super) struct Line {
    stopped: Arc<AtomicBool>,
    shutdown: ShutdownHandle,
}

impl Line {
    /// Marks the connection dead and closes its channel, which tells the client.
    pub(super) fn cut(&self) {
        self.stopped.store(true, Ordering::Release);
        self.shutdown.shutdown();
    }

    /// Whether the connection it leads to is there still.
    pub(super) fn is_open(&self) -> bool {
        Arc::strong_count(&self.stopped) > 1
    }
}

pub(super) struct Connection {
    server: Server,
    shutdown: ShutdownHandle,
    progress: Progress,
}

impl Connection {
    /// Lets go of the views kept for its opens, once it serves no more.
    fn forget_views(&self) {
        #[cfg(target_os = "macos")]
        crate::os::views::end_connection(&self.progress);
    }
}

#[cfg(target_os = "macos")]
impl Connection {
    pub(super) fn describe(&mut self) -> String {
        let is_over = self.server.is_over();
        format!("over: {is_over}; {}", self.server.plugins().describe())
    }
}

impl Connection {
    /// Serves what `offer` leads to. On a failure the offer is dropped, which closes the channel.
    pub(super) fn start(
        main: MainThreadMarker,
        offer: Offer,
        waker: &Waker,
    ) -> io::Result<(Connection, Line)> {
        let (mut sender, mut receiver) = offer.end.open(MAX_MESSAGE)?;
        let shutdown = receiver.shutdown_handle();
        let stopped = Arc::new(AtomicBool::new(false));
        // The plugin's processor is lost with the thread, so the connection ends.
        let on_audio_panic: OnAudioPanic = {
            let (stopped, shutdown, waker) =
                (Arc::clone(&stopped), shutdown.clone(), waker.clone());
            Arc::new(move || {
                stopped.store(true, Ordering::Release);
                shutdown.shutdown();
                waker.wake();
            })
        };
        let progress = offer.progress;
        let taken = progress.clone();
        #[cfg(target_os = "macos")]
        let editors = Editors::Views(crate::os::views::Views::new(
            progress.clone(),
            waker.clone(),
        ));
        #[cfg(not(target_os = "macos"))]
        let editors = Editors::None;
        let fronted = Fronted {
            on_audio_panic,
            loads: Loads::SeparateAudioUnits,
            editors,
            has_ara: false,
            on_take: Some(Box::new(move |call| taken.record_taken(call))),
        };
        let (outgoing, queued) = mpsc::channel::<Vec<u8>>();
        let mut plugins = Plugins::new(main, Outbox::Queue(outgoing), waker.clone(), fronted);
        let stop_writing = shutdown.clone();
        // Neither thread is joined: each ends once the channel has.
        thread::Builder::new()
            .name("tp-server-write".to_owned())
            .spawn(move || {
                for message in queued {
                    if sender.send(&message).is_err() {
                        stop_writing.shutdown();
                        break;
                    }
                }
            })?;
        let audio = plugins.ara_audio_ends();
        let (queue, events) = mpsc::channel();
        let (dead, wake) = (Arc::clone(&stopped), waker.clone());
        thread::Builder::new()
            .name("tp-server-read".to_owned())
            .spawn(move || {
                let ended = move || {
                    dead.store(true, Ordering::Release);
                    audio.end();
                };
                server::read(&mut receiver, &queue, &wake, ended);
            })?;
        // Before the first message, whose limit counts from here.
        progress.take_connection();
        // A client that is gone already is found by the reader.
        let _ = plugins.send_hello();
        let mut server = Server::new(events, plugins);
        server.stop_at(Arc::clone(&stopped));
        let line = Line {
            stopped,
            shutdown: shutdown.clone(),
        };
        // A view is kept for it from now on, until it ends.
        #[cfg(target_os = "macos")]
        crate::os::views::add_connection(progress.clone());
        Ok((
            Connection {
                server,
                shutdown,
                progress,
            },
            line,
        ))
    }
}

impl Visit for Connection {
    fn visit(&mut self, is_nested: bool) -> Visited {
        let idle = Visited {
            is_gone: false,
            has_more: false,
            due: None,
            leaked: 0,
            is_only_leaked: false,
        };
        if !self.server.is_over() {
            if is_nested {
                return Visited {
                    has_more: self.server.turn_under_plugins(),
                    ..idle
                };
            }
            // The core's own pass, whose wait is the app's run loop.
            if let Ok(wait) = self.server.before_wait() {
                let woken = Woken {
                    ready: Vec::new(),
                    called: true,
                };
                if self.server.after_wait(woken).is_none() {
                    let now = Instant::now();
                    return Visited {
                        has_more: wait.until.is_some_and(|until| until <= now),
                        due: wait.until,
                        ..idle
                    };
                }
            }
        }
        if is_nested {
            return idle;
        }
        // Dead: the client is told, and what can be ended is. A thread that stops later wakes the loop.
        self.shutdown.shutdown();
        self.forget_views();
        let is_gone = self.server.plugins().end_all();
        let leaked = self.server.plugins().leaked();
        let is_only_leaked = !is_gone && leaked == self.server.plugins().len();
        Visited {
            is_gone,
            due: (!is_gone && !is_only_leaked).then(|| Instant::now() + CHECK_AGAIN),
            leaked,
            is_only_leaked,
            ..idle
        }
    }

    fn give_up(&mut self) -> usize {
        self.shutdown.shutdown();
        self.forget_views();
        self.server.plugins().len()
    }
}
