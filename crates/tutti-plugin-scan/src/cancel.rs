use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Weak};

use tutti_rt_lock::Mutex;

use crate::probes::Event;

/// Stops scans and lists of presets from another thread, for example when your user clicks
/// "Cancel".
///
/// Dropping a [`Scan`](crate::Scan) stops it too. Use a handle when whoever owns the scan is blocked
/// in it, when you want the steps of what was already found before it ends, or to stop
/// [`Scanner::presets`](crate::Scanner::presets), which a dropped reply does not.
///
/// Give a clone to [`Scanner::with_cancel`](crate::Scanner::with_cancel), and call
/// [`cancel`](Self::cancel) on the other. Once cancelled it stays so: use a new handle for the next
/// scan.
#[derive(Clone, Debug, Default)]
pub struct CancelHandle(Arc<Shared>);

#[derive(Debug, Default)]
struct Shared {
    cancelled: AtomicBool,
    /// What wakes each `Probes` that was given the handle and is not dropped.
    probes: Mutex<Vec<Weak<Sender<Event>>>>,
}

impl CancelHandle {
    /// Creates a handle.
    ///
    /// # Examples
    ///
    /// All clones are one handle:
    ///
    /// ```
    /// use tutti_plugin_scan::CancelHandle;
    ///
    /// let cancel = CancelHandle::new();
    /// let for_the_scanner = cancel.clone();
    /// assert!(!for_the_scanner.is_cancelled());
    ///
    /// cancel.cancel();
    /// assert!(for_the_scanner.is_cancelled());
    /// ```
    pub fn new() -> CancelHandle {
        CancelHandle::default()
    }

    /// Stops the scans and lists that have this handle. It returns at once.
    ///
    /// A search of the folders stops at the next entry it meets, and leaves the database as it was.
    ///
    /// Files that are still being opened are given up. Nothing is recorded about them, so the next
    /// scan opens them again. A file whose result has already arrived is recorded.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::SeqCst);
        for probes in self.lock().drain(..) {
            if let Some(events) = probes.upgrade() {
                // A `Probes` that has gone since has nobody to wake.
                let _ = events.send(Event::Cancel);
            }
        }
    }

    /// Returns whether [`cancel`](Self::cancel) was called.
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    /// Has `cancel` send to `events` for as long as they are there. One that came before does not:
    /// the flag, which a `Probes` reads before it waits, says it.
    pub(crate) fn listen(&self, events: &Arc<Sender<Event>>) {
        let mut probes = self.lock();
        probes.retain(|each| each.strong_count() > 0);
        probes.push(Arc::downgrade(events));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Weak<Sender<Event>>>> {
        self.0.probes.lock()
    }
}
