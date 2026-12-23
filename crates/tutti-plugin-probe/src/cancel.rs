use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::probes::Event;

/// Stops scans from any thread.
///
/// Clones stop the same scans. A cancelled handle stays cancelled: a scan that is given one stops at once, so each scan
/// an app may cancel by itself gets a new handle.
#[derive(Clone, Debug, Default)]
pub struct CancelHandle(Arc<Shared>);

#[derive(Debug, Default)]
struct Shared {
    cancelled: AtomicBool,
    /// What wakes each `Probes` that was given the handle and is not dropped.
    probes: Mutex<Vec<Weak<Sender<Event>>>>,
}

impl CancelHandle {
    /// A handle that is not cancelled.
    pub fn new() -> CancelHandle {
        CancelHandle::default()
    }

    /// Asks what was given the handle to stop, and returns at once; a `next` that is blocked returns. Every running
    /// probe is given up (one that had delivered its result first is still described) and no other file is opened.
    /// Nothing is recorded about the plugins given up, so the next scan opens them.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::SeqCst);
        for probes in self.lock().drain(..) {
            if let Some(events) = probes.upgrade() {
                // A `Probes` that has gone since has nobody to wake.
                let _ = events.send(Event::Cancel);
            }
        }
    }

    /// Whether [`cancel`](Self::cancel) was called.
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    /// Has `cancel` send to `events` for as long as they are there. One that came before does not: the flag, which a
    /// `Probes` reads before it waits, says it.
    pub(crate) fn listen(&self, events: &Arc<Sender<Event>>) {
        let mut probes = self.lock();
        probes.retain(|each| each.strong_count() > 0);
        probes.push(Arc::downgrade(events));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Weak<Sender<Event>>>> {
        self.0.probes.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
