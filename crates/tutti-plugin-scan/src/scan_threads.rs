//! The two threads of a [`Scan`](crate::Scan), and what they and the scan hand each other.
//!
//! `tp-search` searches the folders, reads the system's list and takes up what an earlier scan
//! left, once. It can be stuck on a dead mount for as long as the OS likes, so nothing joins it.
//!
//! A panic of either is kept for the scan's next look, which unwinds with it.
//!
//! `tp-scan` drives the [`Probes`]: it starts children when the scan asks for a result, finishes
//! them as they exit, kills those past their limits whether or not anyone asks, and deletes the
//! files of what the app has saved. Dropping the [`ScanThreads`] joins it, which gives every
//! running child up.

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
use crate::prober::HookPoint;
use crate::probes::Event;
use crate::{
    CancelHandle, Finished, Folder, Job, Pending, Prober, Probes, UnreadableKind,
    find_plugin_files, now, recover, registered_plugins,
};

/// What the search of the folders found, and what it took up from an earlier scan.
#[derive(Debug)]
pub(crate) struct FolderSearch {
    pub(crate) found_files: SearchResult,
    pub(crate) registered_plugins: Option<Vec<PluginRecord>>,
    pub(crate) recovered_results: Vec<Pending>,
}

/// What the scan and its threads hand each other.
#[derive(Debug, Default)]
pub(crate) struct ScanMessages {
    /// The search's answer: `Some(None)` when it was cancelled before it was through.
    pub(crate) folder_search: Option<Option<Box<FolderSearch>>>,
    /// The jobs the scan made of the search, for the thread that drives the probes.
    pub(crate) new_jobs: Option<Vec<Job>>,
    /// The scan waits for a result: start what there is room for.
    pub(crate) is_result_requested: bool,
    /// The results the app has saved, whose files are to be deleted.
    pub(crate) saved_results: Vec<Pending>,
    /// The results not yet taken, in the order their children ended.
    pub(crate) finished_results: VecDeque<Finished>,
    /// Asked, and there is nothing more to come.
    pub(crate) is_scan_ended: bool,
    /// The scan is dropped, or done with its threads.
    is_stop_requested: bool,
    /// Who to wake when there is something.
    pub(crate) scan_waker: Option<Waker>,
    /// What one of the threads panicked with.
    pub(crate) thread_panic: Option<Box<dyn Any + Send>>,
}

#[derive(Debug, Default)]
struct ScanShared {
    messages: Mutex<ScanMessages>,
    /// The scan is dropped: the search stops at its next entry.
    is_scan_dropped: AtomicBool,
}

impl ScanShared {
    fn wake_scan(&self) {
        let waker = self.messages.lock().scan_waker.take();
        // Out of the lock: a waker may poll the scan at once.
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// The scan's end of its threads.
#[derive(Debug)]
pub(crate) struct ScanThreads {
    shared: Arc<ScanShared>,
    driver_events: Sender<Event>,
    driver_thread: Option<JoinHandle<()>>,
}

impl ScanThreads {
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
    ) -> ScanThreads {
        // Made here, so that a cancel wakes it from this moment on.
        let probes = Probes::new(prober, Vec::new());
        let events = probes.events();
        let shared = Arc::new(ScanShared::default());
        let thread = {
            let shared = Arc::clone(&shared);
            thread::Builder::new()
                .name("tp-scan".to_owned())
                .spawn(move || run_catching_panic(&shared, || drive_probes(probes, &shared)))
                .expect("a thread for the scan")
        };
        let threads = ScanThreads {
            shared: Arc::clone(&shared),
            driver_events: events,
            driver_thread: Some(thread),
        };
        let prober = prober.clone();
        thread::Builder::new()
            .name("tp-search".to_owned())
            .spawn(move || {
                run_catching_panic(&shared, || {
                    #[cfg(test)]
                    prober.call_at(HookPoint::BeforeSearch);
                    let search =
                        search_folders(&prober, &folders, reads_registered, &database, &shared);
                    shared.messages.lock().folder_search = Some(search.map(Box::new));
                    shared.wake_scan();
                });
            })
            .expect("a thread for the search");
        threads
    }

    pub(crate) fn messages(&self) -> MutexGuard<'_, ScanMessages> {
        self.shared.messages.lock()
    }

    /// Has `tp-scan` look at the messages.
    pub(crate) fn wake_scan_thread(&self) {
        // A thread that has ended has nothing left to do.
        let _ = self.driver_events.send(Event::ScanMessage);
    }
}

impl Drop for ScanThreads {
    fn drop(&mut self) {
        self.shared.is_scan_dropped.store(true, Ordering::Release);
        self.shared.messages.lock().is_stop_requested = true;
        self.wake_scan_thread();
        // It ends once every child is given up, which takes `Limits::kill_timeout` at most.
        if let Some(thread) = self.driver_thread.take() {
            // It catches its own panics.
            let _ = thread.join();
        }
    }
}

fn search_folders(
    prober: &Prober,
    folders: &[Folder],
    reads_registered: bool,
    database: &Database,
    shared: &ScanShared,
) -> Option<FolderSearch> {
    let cancel: &CancelHandle = &prober.cancel;
    let mut is_stopped = || cancel.is_cancelled() || shared.is_scan_dropped.load(Ordering::Acquire);
    let found_files = find_plugin_files(folders, &mut is_stopped)?;
    let registered_records = reads_registered.then(registered_plugins).flatten();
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
    Some(FolderSearch {
        found_files,
        registered_plugins: registered_records,
        recovered_results: recovered.pending,
    })
}

/// Runs a thread's work, and keeps what it panics with for the scan, so that nobody waits for it
/// for ever or takes the scan for one that is over.
fn run_catching_panic(shared: &ScanShared, work: impl FnOnce()) {
    // Nothing of the work's is looked at after it unwound but the messages, whose lock does not
    // poison.
    if let Err(panic) = panic::catch_unwind(AssertUnwindSafe(work)) {
        shared.messages.lock().thread_panic = Some(panic);
        shared.wake_scan();
    }
}

fn drive_probes(mut probes: Probes, shared: &ScanShared) {
    #[cfg(test)]
    probes.prober().call_at(HookPoint::BeforeDriving);
    let mut is_cancel_told = false;
    loop {
        let (saved, jobs, is_result_requested, is_stop_requested) = {
            let mut messages = shared.messages.lock();
            (
                std::mem::take(&mut messages.saved_results),
                messages.new_jobs.take(),
                messages.is_result_requested,
                messages.is_stop_requested,
            )
        };
        for saved in saved {
            // Files that cannot be deleted are read again by the next scan, which then changes nothing.
            let _ = saved.commit();
        }
        if is_stop_requested {
            // Dropping the probes gives up every child that runs.
            return;
        }
        if let Some(jobs) = jobs {
            #[cfg(test)]
            probes.prober().call_at(HookPoint::TakingJobs);
            probes.add_jobs(jobs);
        }
        // Not while a result waits to be given out: that answers the ask, and what it showed is to
        // be saved before the file is opened again.
        if is_result_requested && !probes.has_finished_result() && !probes.is_to_cancel() {
            probes.start_allowed();
        }
        probes.check_running_children();
        let is_news = {
            let mut messages = shared.messages.lock();
            let mut is_news = false;
            // Taken before the end is judged, which asks that none is left.
            let is_ended =
                is_result_requested && messages.new_jobs.is_none() && probes.is_out_of_work();
            while let Some(finished) = probes.take_finished_result() {
                messages.finished_results.push_back(finished);
                is_news = true;
            }
            if is_ended {
                messages.is_scan_ended = true;
                is_news = true;
            }
            if is_news {
                messages.is_result_requested = false;
            }
            is_news
        };
        if is_news {
            shared.wake_scan();
        }
        // A scan that still searches ends on a cancel, whatever the search is stuck on. The flag
        // is read, not the event, which may have been taken before there was anything to give up.
        if !is_cancel_told && probes.prober().cancel.is_cancelled() {
            is_cancel_told = true;
            shared.wake_scan();
        }
        probes.wait();
    }
}
