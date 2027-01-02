//! The front on the app's run loop. There is one per process, registered for good, as the OS may
//! call it at any time; each [`InAppServer`](super::InAppServer) is a way in for as long as it
//! lives.

use std::cell::{Cell, OnceCell, RefCell};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use tutti_plugin_client::raw_window_handle::WindowHandle;
use tutti_plugin_client::{Front, InAppConnector, Offer, Progress};
use tutti_plugin_host::MainThreadMarker;
use tutti_plugin_host::web_time::Instant;
use tutti_plugin_types::hosting::{self, NeverBlock};
use tutti_plugin_types::{Error, ErrorKind};

use crate::in_app::connection::{Connection, Line};
use crate::in_app::turns::Turns;
use crate::os::Waker;
use crate::os::app_loop::{AppLoop, Fired};

/// How long the app's events have the thread between two turns of work that waits.
const BETWEEN_TURNS: Duration = Duration::from_millis(1);

/// One server's way in: what its connector holds.
struct Door {
    is_open: Arc<AtomicBool>,
    offers: Sender<(Offer, Arc<AtomicBool>)>,
    waker: Waker,
}

impl Front for Door {
    fn accept(&self, offer: Offer) -> Result<(), Error> {
        let gone = || {
            Error::new(
                ErrorKind::Gone,
                "connect: the server in your app was dropped",
            )
        };
        if !self.is_open.load(Ordering::Acquire) {
            return Err(gone());
        }
        self.offers
            .send((offer, Arc::clone(&self.is_open)))
            .map_err(|_| gone())?;
        self.waker.wake();
        Ok(())
    }

    fn keep_view(&self, window: WindowHandle<'_>, progress: &Progress) -> Result<u64, Error> {
        let Some(main) = MainThreadMarker::new() else {
            let what = "open: an AppKit view is for the main thread";
            return Err(Error::new(ErrorKind::WrongThread, what));
        };
        if !self.is_open.load(Ordering::Acquire) {
            let what = "open: the server in your app was dropped";
            return Err(Error::new(ErrorKind::Gone, what));
        }
        crate::os::views::keep(window, progress, main)
    }
}

struct MainFront {
    main: MainThreadMarker,
    app_loop: &'static AppLoop,
    waker: Waker,
    offer_sender: Sender<(Offer, Arc<AtomicBool>)>,
    offers: Receiver<(Offer, Arc<AtomicBool>)>,
    turns: Turns<Connection>,
    /// Apart from the connections, which are out of reach while they are visited.
    lines: RefCell<Vec<Line>>,
    /// A server is there.
    has_server: Cell<bool>,
}

impl MainFront {
    fn register(main: MainThreadMarker) -> std::io::Result<&'static MainFront> {
        let (app_loop, waker) = AppLoop::new()?;
        let (offer_sender, offers) = mpsc::channel();
        let front: &'static MainFront = Box::leak(Box::new(MainFront {
            main,
            app_loop,
            waker,
            offer_sender,
            offers,
            turns: Turns::new(),
            lines: RefCell::new(Vec::new()),
            has_server: Cell::new(false),
        }));
        app_loop.start(front)?;
        Ok(front)
    }

    fn accept_offers(&self) {
        while let Ok((offer, is_open)) = self.offers.try_recv() {
            // One made before its server was dropped, and closed by being dropped here.
            if !is_open.load(Ordering::Acquire) {
                continue;
            }
            // A failure drops the offer, and the client finds its channel closed.
            if let Ok((connection, line)) = Connection::start(self.main, offer, &self.waker) {
                let mut lines = self.lines.borrow_mut();
                lines.retain(Line::is_open);
                lines.push(line);
                drop(lines);
                self.turns.add(connection);
            }
        }
    }
}

impl Fired for MainFront {
    fn fire(&self, is_loop_nested: bool) -> Option<Instant> {
        self.accept_offers();
        let next = self.turns.run(is_loop_nested);
        if next.is_due_now {
            Some(Instant::now() + BETWEEN_TURNS)
        } else {
            next.due
        }
    }

    fn has_deferred(&self) -> bool {
        self.turns.has_deferred()
    }
}

thread_local! {
    /// The process's front, once there is one: set and read on the main thread alone, and never by
    /// the run loop's calls.
    static FRONT: OnceCell<&'static MainFront> = const { OnceCell::new() };
}

/// What the server in the app is doing, in words, for a trial that gives up on it. Empty off the
/// main thread, and before there was a server.
#[doc(hidden)]
pub fn in_app_state() -> String {
    FRONT.with(|front| {
        let Some(front) = front.get() else {
            return String::new();
        };
        format!(
            "server there: {}\n{}\n{}",
            front.has_server.get(),
            front.app_loop.describe(),
            front.turns.describe(Connection::describe),
        )
    })
}

/// Puts another limit on how long the servers of this program wait for a plugin to make its
/// editor, for a trial; `None` for the usual one.
#[doc(hidden)]
pub fn set_in_app_open_limit(limit: Option<std::time::Duration>) {
    crate::plugins::set_open_limit(limit);
}

/// How many editor opens of this program's servers asked their plugin more than once, for a trial.
#[doc(hidden)]
pub fn in_app_opens_asked_again() -> u64 {
    crate::plugins::opens_asked_again()
}

/// A server while it lives.
pub(super) struct Guard {
    front: &'static MainFront,
    is_open: Arc<AtomicBool>,
    connector: InAppConnector,
    _never_block: NeverBlock,
}

impl Guard {
    pub(super) fn new(main: MainThreadMarker) -> Result<Guard, Error> {
        let failed = |e| {
            Error::new(ErrorKind::Io, "in-app server: no source on the run loop").with_source(e)
        };
        let front = FRONT
            .with(|cell| -> io::Result<&'static MainFront> {
                if let Some(front) = cell.get() {
                    return Ok(front);
                }
                let front = MainFront::register(main)?;
                let _ = cell.set(front);
                Ok(front)
            })
            .map_err(failed)?;
        if front.has_server.get() || front.turns.has_unended_connection() {
            let what = "in-app server: there is one already, or the last one is still ending";
            return Err(Error::new(ErrorKind::Busy, what));
        }
        front.has_server.set(true);
        let is_open = Arc::new(AtomicBool::new(true));
        let door = Door {
            is_open: Arc::clone(&is_open),
            offers: front.offer_sender.clone(),
            waker: front.waker.clone(),
        };
        Ok(Guard {
            front,
            is_open,
            connector: InAppConnector::new(Arc::new(door)),
            _never_block: hosting::never_block(),
        })
    }

    pub(super) fn connector(&self) -> InAppConnector {
        self.connector.clone()
    }

    pub(super) fn leaked(&self) -> usize {
        self.front.turns.leaked()
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.is_open.store(false, Ordering::Release);
        self.front.lines.borrow().iter().for_each(Line::cut);
        self.front.has_server.set(false);
        // What is offered and not taken is closed, and what is there ends, in turns to come.
        self.front.waker.wake();
        self.front.app_loop.fire_soon();
    }
}
