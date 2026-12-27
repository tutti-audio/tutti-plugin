//! The two threads of a [`Scan`](crate::Scan), and what they and the scan hand each other.
//!
//! `tp-search` searches the folders, reads the system's list and takes up what an earlier scan
//! left, once. It can be stuck on a dead mount for as long as the OS likes, so nothing joins it.
//!
//! A panic of either is kept for the scan's next look, which unwinds with it.
//!
//! `tp-scan` drives the [`Probes`]: it starts children when the scan asks for a result, finishes
//! them as they exit, kills those past their limits whether or not anyone asks, and deletes the
//! files of what the app has saved. Dropping the [`Driver`] joins it, which gives every running
//! child up.

use std::any::Any;
use std::collections::VecDeque;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
use std::sync::MutexGuard;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::task::Waker;
use std::thread::{self, JoinHandle};

use tutti_plugin_db::{Database, PluginRecord, SearchResult};
use tutti_rt_lock::Mutex;

#[cfg(test)]
use crate::prober::Point;
use crate::probes::Event;
use crate::{
    CancelHandle, Finished, Folder, Job, Pending, Prober, Probes, UnreadableKind,
    find_plugin_files, now, recover, registered_plugins,
};

/// What the search of the folders found, and what it took up from an earlier scan.
#[derive(Debug)]
pub(crate) struct Search {
    pub(crate) result: SearchResult,
    pub(crate) registered: Option<Vec<PluginRecord>>,
    pub(crate) recovered: Vec<Pending>,
}

/// What the scan and its threads hand each other.
#[derive(Debug, Default)]
pub(crate) struct Exchange {
    /// The search's answer: `Some(None)` when it was cancelled before it was through.
    pub(crate) search: Option<Option<Box<Search>>>,
    /// The jobs the scan made of the search, for the driver.
    pub(crate) jobs: Option<Vec<Job>>,
    /// The scan waits for a result: start what there is room for.
    pub(crate) is_asked: bool,
    /// The results the app has saved, whose files are to be deleted.
    pub(crate) saved: Vec<Pending>,
    /// The results not yet taken, in the order their children ended.
    pub(crate) finished: VecDeque<Finished>,
    /// Asked, and there is nothing more to come.
    pub(crate) is_ended: bool,
    /// The scan is dropped, or done with the driver.
    stop: bool,
    /// Who to wake when there is something.
    pub(crate) waker: Option<Waker>,
    /// What one of the threads panicked with.
    pub(crate) panic: Option<Box<dyn Any + Send>>,
}

#[derive(Debug, Default)]
struct Both {
    exchange: Mutex<Exchange>,
    /// The scan is dropped: the search stops at its next entry.
    is_dropped: AtomicBool,
}

impl Both {
    fn wake(&self) {
        let waker = self.exchange.lock().waker.take();
        // Out of the lock: a waker may poll the scan at once.
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// The scan's end of its threads.
#[derive(Debug)]
pub(crate) struct Driver {
    both: Arc<Both>,
    events: Sender<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Driver {
    /// Starts the threads of a scan of `folders`, against `database` as it is now.
    ///
    /// # Panics
    ///
    /// If the system cannot start a thread, as [`std::thread::spawn`] does.
    pub(crate) fn start(
        prober: &Prober,
        folders: Vec<Folder>,
        reads_registered: bool,
        database: Database,
    ) -> Driver {
        // Made here, so that a cancel wakes it from this moment on.
        let probes = Probes::new(prober, Vec::new());
        let events = probes.events();
        let both = Arc::new(Both::default());
        let thread = {
            let both = Arc::clone(&both);
            thread::Builder::new()
                .name("tp-scan".to_owned())
                .spawn(move || guarded(&both, || drive(probes, &both)))
                .expect("a thread for the scan")
        };
        let driver = Driver {
            both: Arc::clone(&both),
            events,
            thread: Some(thread),
        };
        let prober = prober.clone();
        thread::Builder::new()
            .name("tp-search".to_owned())
            .spawn(move || {
                guarded(&both, || {
                    #[cfg(test)]
                    prober.reach(Point::Search);
                    let search = search(&prober, &folders, reads_registered, &database, &both);
                    both.exchange.lock().search = Some(search.map(Box::new));
                    both.wake();
                });
            })
            .expect("a thread for the search");
        driver
    }

    pub(crate) fn exchange(&self) -> MutexGuard<'_, Exchange> {
        self.both.exchange.lock()
    }

    /// Has the driver look at the exchange.
    pub(crate) fn nudge(&self) {
        // A driver that has gone has nothing left to do.
        let _ = self.events.send(Event::Wake);
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.both.is_dropped.store(true, Ordering::Release);
        self.both.exchange.lock().stop = true;
        self.nudge();
        // It ends once every child is given up, which takes `Limits::kill_timeout` at most.
        if let Some(thread) = self.thread.take() {
            // It catches its own panics.
            let _ = thread.join();
        }
    }
}

fn search(
    prober: &Prober,
    folders: &[Folder],
    reads_registered: bool,
    database: &Database,
    both: &Both,
) -> Option<Search> {
    let cancel: &CancelHandle = &prober.cancel;
    let mut is_stopped = || cancel.is_cancelled() || both.is_dropped.load(Ordering::Acquire);
    let result = find_plugin_files(folders, &mut is_stopped)?;
    let registered = reads_registered.then(registered_plugins).flatten();
    if is_stopped() {
        return None;
    }
    let recovered = recover(&prober.dir, now(), database, &prober.policy);
    for unreadable in recovered.unreadable {
        // Left by another build of the app, or cut by a power loss: it says nothing of a plugin, now or later.
        if matches!(
            unreadable.kind,
            UnreadableKind::Input(_) | UnreadableKind::State
        ) {
            let _ = prober.dir.remove_unreadable(&unreadable);
        }
    }
    Some(Search {
        result,
        registered,
        recovered: recovered.pending,
    })
}

/// Runs a thread's work, and keeps what it panics with for the scan, so that nobody waits for it
/// for ever or takes the scan for one that is over.
fn guarded(both: &Both, work: impl FnOnce()) {
    // Nothing of the work's is looked at after it unwound but the exchange, whose lock does not
    // poison.
    if let Err(panic) = panic::catch_unwind(AssertUnwindSafe(work)) {
        both.exchange.lock().panic = Some(panic);
        both.wake();
    }
}

fn drive(mut probes: Probes, both: &Both) {
    #[cfg(test)]
    probes.prober().reach(Point::Drive);
    let mut is_cancel_told = false;
    loop {
        let (saved, jobs, is_asked, stop) = {
            let mut exchange = both.exchange.lock();
            (
                std::mem::take(&mut exchange.saved),
                exchange.jobs.take(),
                exchange.is_asked,
                exchange.stop,
            )
        };
        for saved in saved {
            // Files that cannot be deleted are read again by the next scan, which then changes nothing.
            let _ = saved.commit();
        }
        if stop {
            // Dropping the probes gives up every child that runs.
            return;
        }
        if let Some(jobs) = jobs {
            #[cfg(test)]
            probes.prober().reach(Point::Jobs);
            probes.add(jobs);
        }
        // Not while a result waits to be given out: that answers the ask, and what it showed is to
        // be saved before the file is opened again.
        if is_asked && !probes.has_finished() && !probes.is_to_cancel() {
            probes.start_allowed();
        }
        probes.tend();
        let is_news = {
            let mut exchange = both.exchange.lock();
            let mut is_news = false;
            // Taken before the end is judged, which asks that none is left.
            let is_ended = is_asked && exchange.jobs.is_none() && probes.is_idle();
            while let Some(finished) = probes.take_finished() {
                exchange.finished.push_back(finished);
                is_news = true;
            }
            if is_ended {
                exchange.is_ended = true;
                is_news = true;
            }
            if is_news {
                exchange.is_asked = false;
            }
            is_news
        };
        if is_news {
            both.wake();
        }
        // A scan that still searches ends on a cancel, whatever the search is stuck on. The flag
        // is read, not the event, which may have been taken before there was anything to give up.
        if !is_cancel_told && probes.prober().cancel.is_cancelled() {
            is_cancel_told = true;
            both.wake();
        }
        probes.wait();
    }
}
