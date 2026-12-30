//! [`Scan`]: a scan in progress.

use std::any::Any;
use std::fmt;
use std::iter::FusedIterator;
use std::panic;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use futures_core::Stream;
use futures_core::stream::FusedStream;
use tutti_plugin_db::{Database, DiffEntry, Skipped, Status};

use crate::scan_threads::{FolderSearch, ScanThreads};
use crate::{Job, NotRecorded, Pending, ScanJob, Scanner, scan_jobs};

/// A scan in progress, made by [`Scanner::scan`]: a [`Stream`] of its steps.
///
/// Await the steps, or block for them with [`wait_next`](Self::wait_next) or a `for` loop. To block
/// for a limited time, use [`wait_next_timeout`](Self::wait_next_timeout). A scan does nothing until
/// you ask for its first step.
///
/// # Saving
///
/// Save the [`database`](Self::database) after each step, before you ask for the next one. A step
/// counts as saved when the next step is handed to you; the last one, when a scan that has ended is
/// dropped, and not if it is dropped by a panic. A call that returns no step, pending or `None`,
/// saves nothing. What does not count as saved, the next scan puts into the database again in its
/// first step, which changes nothing in a database that has it already.
///
/// The scan borrows your database until it is dropped. So inside a `for` loop you cannot reach the
/// database, and every step counts as saved before you can save: if your app stops before its save
/// after the loop, the next scan opens all the files of that scan again. A loop over
/// [`wait_next`](Self::wait_next) that saves after each step keeps the results.
///
/// A step that you have not got is never lost. Waiting for a step may be given up at any time, as
/// `select!` does: the database changes only in the call that returns the step, and the step comes
/// from a later call.
///
/// # While you do not ask
///
/// The files that are being opened go on, and one that is past its limit is killed all the same. No
/// other file is opened until you ask, so your app has saved what one file showed before the file is
/// opened again to confirm it.
///
/// # Ending
///
/// A cancelled scan ends early, even while a folder is being searched, and
/// [`remaining`](Self::remaining) says how many files it did not open. Dropping a scan stops it: the processes it started are killed, and the drop returns when
/// they have ended, or after [`Limits::kill_timeout`](crate::Limits::kill_timeout). It never waits
/// for a folder that is being searched: a search that the OS does not answer, as on a mount that
/// is gone, stays with its thread until the OS does.
///
/// # Panics
///
/// The first step panics if the system cannot start a thread, as [`std::thread::spawn`] does. A
/// panic of one of the scan's own threads is passed on to the next call that looks for a step, and
/// the scan has ended then.
///
/// # Examples
///
/// Saving after each step:
///
/// ```no_run
/// use tutti_plugin_scan::Scanner;
/// use tutti_plugin_scan::tutti_plugin_db::Database;
///
/// # fn save(_: &Database) {}
/// # fn example(scanner: &Scanner, mut database: Database) {
/// let mut scan = scanner.scan(&mut database);
/// while let Some(_step) = scan.wait_next() {
///     save(scan.database());
/// }
/// # }
/// ```
///
/// In async code, with the `StreamExt` of the `futures` crate or the like, or as here:
///
/// ```no_run
/// use std::future::poll_fn;
/// use std::pin::Pin;
///
/// use tutti_plugin_scan::Scan;
/// use tutti_plugin_scan::futures_core::Stream;
/// use tutti_plugin_scan::tutti_plugin_db::Database;
///
/// async fn run(scan: &mut Scan<'_>, mut save: impl FnMut(&Database)) {
///     while let Some(_step) = poll_fn(|cx| Pin::new(&mut *scan).poll_next(cx)).await {
///         save(scan.database());
///     }
/// }
/// ```
#[derive(Debug)]
#[must_use = "a scan does nothing until it is asked for a step"]
pub struct Scan<'a> {
    scanner: Scanner,
    database: &'a mut Database,
    phase: ScanPhase,
    /// What the last step put in the database.
    unsaved_results: Vec<Pending>,
    skipped: Vec<Skipped>,
    remaining: usize,
    /// The waker of the last task that polled: a wait that blocks takes its place.
    task: Option<Waker>,
}

/// How far a scan has got.
#[derive(Debug)]
enum ScanPhase {
    NotStarted,
    Searching(ScanThreads),
    Scanning(ScanThreads),
    Ended,
}

/// One step of a [`Scan`].
///
/// # Examples
///
/// Showing phase:
///
/// ```
/// use tutti_plugin_scan::Scanned;
///
/// fn show(step: &Scanned) {
///     match step {
///         Scanned::Folders { files } => println!("{files} files to open"),
///         Scanned::File { path, result: Ok(status) } => println!("{}: {status:?}", path.display()),
///         Scanned::File { path, result: Err(why) } => println!("{}: {why}", path.display()),
///         _ => {}
///     }
/// }
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Scanned {
    /// The folders have been searched. This is always the first step.
    ///
    /// Files that were moved or removed are up to date in the database now, and so are the Audio
    /// Units if [`with_standard_folders`](Scanner::with_standard_folders) was called.
    Folders {
        /// How many files are going to be opened.
        files: usize,
    },
    /// A file was opened.
    ///
    /// A file that crashed or took too long may be opened again by itself, because another plugin
    /// may have caused it. Files opened by themselves come after all the others, so a plugin that
    /// hangs there does not delay the rest. You get a step each time.
    File {
        /// The path of the file.
        path: PathBuf,
        /// What the database says about the file now, or why the scan found out nothing about it.
        result: Result<Status, NotScanned>,
    },
}

/// Why a file could not be scanned, although the plugin is not to blame.
///
/// The process that was to open the file did not start, for example. The next scan tries the file
/// again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotScanned(pub(crate) NotRecorded);

impl fmt::Display for NotScanned {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for NotScanned {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

/// Wakes a thread that blocks for a step.
struct UnparkThread(Thread);

impl Wake for UnparkThread {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

impl<'a> Scan<'a> {
    pub(crate) fn new(scanner: Scanner, database: &'a mut Database) -> Scan<'a> {
        Scan {
            scanner,
            database,
            phase: ScanPhase::NotStarted,
            unsaved_results: Vec::new(),
            skipped: Vec::new(),
            remaining: 0,
            task: None,
        }
    }

    /// Returns the database as it is after the last step.
    pub fn database(&self) -> &Database {
        self.database
    }

    /// Returns how many files still have to be opened.
    pub fn remaining(&self) -> usize {
        self.remaining
    }

    /// Returns the folders and files that could not be searched, for example because your user may
    /// not read them.
    ///
    /// The list is complete after the first step.
    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }

    /// Waits for the next step, or returns `None` when the scan has ended. It blocks, so call it
    /// on another thread than the one that draws your user interface.
    ///
    /// A task that polled the scan is woken when this returns, so that it polls again: the wait
    /// took its place.
    ///
    /// # Examples
    ///
    /// Saving after each step, before the next is asked for:
    ///
    /// ```no_run
    /// # fn save(_: &tutti_plugin_scan::tutti_plugin_db::Database) {}
    /// # fn example(scan: &mut tutti_plugin_scan::Scan<'_>) {
    /// while let Some(_step) = scan.wait_next() {
    ///     save(scan.database());
    /// }
    /// # }
    /// ```
    pub fn wait_next(&mut self) -> Option<Scanned> {
        let waker = Waker::from(Arc::new(UnparkThread(thread::current())));
        loop {
            if let Poll::Ready(step) = self.poll_step(Some(&waker)) {
                self.wake_task();
                return step;
            }
            thread::park();
        }
    }

    /// Has a task that polled do so again: a wait that blocked took its place.
    fn wake_task(&self) {
        if let Some(task) = &self.task {
            task.wake_by_ref();
        }
    }

    /// Waits up to `timeout` for the next step.
    ///
    /// It blocks the thread, as [`wait_next`](Self::wait_next) does. Use it when your app has
    /// something else to do while no step comes, such as drawing progress. As `wait_next` does, it
    /// wakes a task that polled the scan when it returns.
    ///
    /// # Errors
    ///
    /// - [`RecvTimeoutError::Timeout`]: no step came in time. You can wait again.
    /// - [`RecvTimeoutError::Disconnected`]: the scan has ended.
    ///
    /// # Examples
    ///
    /// Showing progress while a slow plugin is opened, and saving after each step:
    ///
    /// ```no_run
    /// use std::sync::mpsc::RecvTimeoutError;
    /// use std::time::Duration;
    ///
    /// # fn save(_: &tutti_plugin_scan::tutti_plugin_db::Database) {}
    /// # fn show_progress(_: usize) {}
    /// # fn example(scan: &mut tutti_plugin_scan::Scan<'_>) {
    /// let refresh = Duration::from_millis(100);
    /// loop {
    ///     match scan.wait_next_timeout(refresh) {
    ///         Ok(_step) => save(scan.database()),
    ///         Err(RecvTimeoutError::Timeout) => show_progress(scan.remaining()),
    ///         Err(RecvTimeoutError::Disconnected) => break,
    ///     }
    /// }
    /// # }
    /// ```
    pub fn wait_next_timeout(&mut self, timeout: Duration) -> Result<Scanned, RecvTimeoutError> {
        let waker = Waker::from(Arc::new(UnparkThread(thread::current())));
        // `None` for a limit too far off to be an instant, which is none.
        let deadline = Instant::now().checked_add(timeout);
        loop {
            if let Poll::Ready(step) = self.poll_step(Some(&waker)) {
                self.wake_task();
                return step.ok_or(RecvTimeoutError::Disconnected);
            }
            match deadline.map(|deadline| deadline.saturating_duration_since(Instant::now())) {
                Some(Duration::ZERO) => {
                    self.wake_task();
                    return Err(RecvTimeoutError::Timeout);
                }
                Some(left) => thread::park_timeout(left),
                None => thread::park(),
            }
        }
    }

    /// Returns a step if one is there. It never waits.
    ///
    /// `None` means that there is no step yet, or that the scan has ended:
    /// [`is_finished`](Self::is_finished) says which. The call starts what there is room for, so a
    /// later one finds more.
    ///
    /// # Examples
    ///
    /// Once a frame, in an app with no executor, saving after each step:
    ///
    /// ```no_run
    /// # fn save(_: &tutti_plugin_scan::tutti_plugin_db::Database) {}
    /// # fn example(scan: &mut tutti_plugin_scan::Scan<'_>) {
    /// while let Some(step) = scan.try_next() {
    ///     println!("{step:?}");
    ///     save(scan.database());
    /// }
    /// if scan.is_finished() {
    ///     println!("done");
    /// }
    /// # }
    /// ```
    pub fn try_next(&mut self) -> Option<Scanned> {
        // No waker: a task that polled stays the one to be woken.
        match self.poll_step(None) {
            Poll::Ready(step) => step,
            Poll::Pending => None,
        }
    }

    /// Returns whether the scan has ended and there are no more steps.
    ///
    /// See [`try_next`](Self::try_next).
    #[must_use]
    pub fn is_finished(&self) -> bool {
        matches!(self.phase, ScanPhase::Ended)
    }

    fn end_scan(&mut self) -> Poll<Option<Scanned>> {
        self.phase = ScanPhase::Ended;
        Poll::Ready(None)
    }

    /// Passes a thread's panic on. Nothing counts as saved by it.
    fn resume_thread_panic(&mut self, panic: Box<dyn Any + Send>) -> ! {
        self.phase = ScanPhase::Ended;
        self.unsaved_results.clear();
        panic::resume_unwind(panic)
    }

    fn poll_step(&mut self, waker: Option<&Waker>) -> Poll<Option<Scanned>> {
        let cancel = &self.scanner.prober.cancel;
        loop {
            match &self.phase {
                ScanPhase::NotStarted => {
                    if cancel.is_cancelled() {
                        return self.end_scan();
                    }
                    self.phase = ScanPhase::Searching(ScanThreads::start(
                        &self.scanner.prober,
                        self.scanner.folders.clone(),
                        self.scanner.registered,
                        self.database.clone(),
                    ));
                }
                ScanPhase::Searching(threads) => {
                    let (panic, search) = {
                        let mut messages = threads.messages();
                        // Before the flag is read: a cancel after that wakes this.
                        if let Some(waker) = waker {
                            messages.scan_waker = Some(waker.clone());
                        }
                        (messages.thread_panic.take(), messages.folder_search.take())
                    };
                    if let Some(panic) = panic {
                        self.resume_thread_panic(panic);
                    }
                    let search = match search {
                        _ if self.scanner.prober.cancel.is_cancelled() => return self.end_scan(),
                        None => return Poll::Pending,
                        Some(None) => return self.end_scan(),
                        Some(Some(search)) => search,
                    };
                    return Poll::Ready(Some(self.apply_folder_search(*search)));
                }
                ScanPhase::Scanning(threads) => {
                    let (panic, finished, is_ended) = {
                        let mut messages = threads.messages();
                        let finished = messages.finished_results.pop_front();
                        let is_step = finished.as_ref().is_some_and(|output| {
                            output.pending.outcome().result != Err(NotRecorded::Cancelled)
                        });
                        if is_step {
                            // The next step is handed out: the last is saved.
                            messages.saved_results.append(&mut self.unsaved_results);
                        }
                        let is_ended = finished.is_none() && messages.is_scan_ended;
                        if finished.is_none() && !messages.is_scan_ended {
                            messages.is_result_requested = true;
                            if let Some(waker) = waker {
                                messages.scan_waker = Some(waker.clone());
                            }
                        }
                        (messages.thread_panic.take(), finished, is_ended)
                    };
                    if let Some(panic) = panic {
                        self.resume_thread_panic(panic);
                    }
                    threads.wake_scan_thread();
                    if is_ended {
                        return self.end_scan();
                    }
                    let Some(output) = finished else {
                        return Poll::Pending;
                    };
                    tracing::debug!(
                        path = %output.pending.outcome().path.display(),
                        exit = ?output.exit,
                        "a scan child ended"
                    );
                    if output.pending.outcome().result == Err(NotRecorded::Cancelled) {
                        // Nothing was learned, so there is nothing to save first.
                        threads.messages().saved_results.push(output.pending);
                        continue;
                    }
                    return Poll::Ready(Some(self.file_step(output.pending)));
                }
                ScanPhase::Ended => return Poll::Ready(None),
            }
        }
    }

    /// The step of a child's result.
    fn file_step(&mut self, pending: Pending) -> Scanned {
        let outcome = pending.outcome();
        let path = outcome.path.clone();
        let again = matches!(&outcome.result, Ok(verdict) if verdict.retry_alone);
        let result = match &outcome.result {
            Ok(verdict) => Ok(verdict.record.status.clone()),
            Err(why) => Err(NotScanned(why.clone())),
        };
        if !again {
            self.remaining = self.remaining.saturating_sub(1);
        }
        self.record_in_database(pending);
        Scanned::File { path, result }
    }

    /// The first step: what the search found, put in the database, and the jobs that follow.
    fn apply_folder_search(&mut self, search: FolderSearch) -> Scanned {
        for pending in search.recovered_results {
            self.record_in_database(pending);
        }
        self.skipped.clone_from(&search.found_files.skipped);
        let entries = search.found_files.diff(self.database);
        for entry in &entries {
            match entry {
                DiffEntry::Moved { file, record } => {
                    // A record of the database's with another path is as valid as it was.
                    let _ = self.database.insert(record.moved_to(file));
                }
                DiffEntry::Removed(record) => {
                    self.database.remove(&record.file.path);
                }
                _ => {}
            }
        }
        if let Some(plugins) = search.registered_plugins {
            self.database.set_registered(plugins);
        }
        let jobs: Vec<ScanJob> = scan_jobs(&entries, &self.scanner.prober.policy).collect();
        self.remaining = jobs.len();
        let jobs = jobs
            .into_iter()
            .map(|job| Job::Scan(Box::new(job)))
            .collect();
        let ScanPhase::Searching(threads) = std::mem::replace(&mut self.phase, ScanPhase::Ended)
        else {
            unreachable!("only a search is applied");
        };
        threads.messages().new_jobs = Some(jobs);
        threads.wake_scan_thread();
        self.phase = ScanPhase::Scanning(threads);
        Scanned::Folders {
            files: self.remaining,
        }
    }

    /// Puts what `pending` says in the database.
    fn record_in_database(&mut self, pending: Pending) {
        if let Ok(verdict) = &pending.outcome().result {
            // A record the scan made is valid.
            let _ = self.database.insert(verdict.record.clone());
        }
        self.unsaved_results.push(pending);
    }
}

impl Stream for Scan<'_> {
    type Item = Scanned;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Scanned>> {
        match &mut self.task {
            Some(task) => task.clone_from(cx.waker()),
            none => *none = Some(cx.waker().clone()),
        }
        self.poll_step(Some(cx.waker()))
    }
}

/// A scan that has ended has given its last step, which counts as saved now.
impl Drop for Scan<'_> {
    fn drop(&mut self) {
        if !self.is_finished() || thread::panicking() {
            return;
        }
        for pending in self.unsaved_results.drain(..) {
            // Files that cannot be deleted are read again by the next scan, which then changes
            // nothing.
            let _ = pending.commit();
        }
    }
}

/// A scan that has ended stays ended.
impl FusedStream for Scan<'_> {
    fn is_terminated(&self) -> bool {
        self.is_finished()
    }
}

impl<'a> IntoIterator for Scan<'a> {
    type Item = Scanned;
    type IntoIter = ScanIter<'a>;

    fn into_iter(self) -> ScanIter<'a> {
        ScanIter(self)
    }
}

/// A [`Scan`] as an [`Iterator`] that blocks for each step, made by its `into_iter`.
///
/// # Examples
///
/// ```no_run
/// use tutti_plugin_scan::Scanner;
/// use tutti_plugin_scan::tutti_plugin_db::Database;
///
/// # fn example(scanner: &Scanner, mut database: Database) {
/// for step in scanner.scan(&mut database) {
///     println!("{step:?}");
/// }
/// # }
/// ```
#[derive(Debug)]
#[must_use = "iterators are lazy and do nothing unless consumed"]
pub struct ScanIter<'a>(Scan<'a>);

impl ScanIter<'_> {
    /// Returns [`Scan::database`].
    ///
    /// See [`Scan`]'s [examples](Scan#examples).
    pub fn database(&self) -> &Database {
        self.0.database()
    }

    /// Returns [`Scan::remaining`].
    ///
    /// See [`Scan`]'s [examples](Scan#examples).
    pub fn remaining(&self) -> usize {
        self.0.remaining()
    }

    /// Returns [`Scan::skipped`].
    ///
    /// See [`Scan`]'s [examples](Scan#examples).
    pub fn skipped(&self) -> &[Skipped] {
        self.0.skipped()
    }
}

impl Iterator for ScanIter<'_> {
    type Item = Scanned;

    fn next(&mut self) -> Option<Scanned> {
        self.0.wait_next()
    }
}

impl FusedIterator for ScanIter<'_> {}

#[cfg(test)]
mod tests {
    use std::panic::AssertUnwindSafe;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex, PoisonError};
    use std::task::Wake;
    use std::time::{Duration, Instant};

    use tempfile::TempDir;

    use super::*;
    use crate::CancelHandle;
    use crate::prober::{HookPoint, TestHook};

    const STEP_TIMEOUT: Duration = Duration::from_secs(30);

    /// A scanner of an empty folder, whose threads call `hook`.
    fn scanner_with_hook(
        folder: &TempDir,
        hook: impl Fn(HookPoint) + Send + Sync + 'static,
    ) -> Scanner {
        let mut scanner = Scanner::new("no program", folder.path().join("state"))
            .unwrap()
            .with_folder(folder.path().join("plugins"));
        scanner.prober.test_hook = TestHook(Some(Arc::new(hook)));
        scanner
    }

    #[test]
    fn a_panic_of_a_thread_of_the_scan_is_the_next_looks() {
        for point in [HookPoint::BeforeSearch, HookPoint::TakingJobs] {
            let folder = tempfile::tempdir().unwrap();
            let scanner = scanner_with_hook(&folder, move |reached| {
                assert!(reached != point, "made to panic at {reached:?}");
            });
            let (done, caught) = mpsc::channel();
            thread::spawn(move || {
                let caught = panic::catch_unwind(AssertUnwindSafe(|| {
                    let mut database = Database::new();
                    let mut scan = scanner.scan(&mut database);
                    while scan.wait_next().is_some() {}
                }));
                let _ = done.send(caught);
            });
            let panic = caught
                .recv_timeout(STEP_TIMEOUT)
                .unwrap_or_else(|_| panic!("{point:?}: the look does not return"))
                .expect_err("the look panics");
            let message = panic.downcast_ref::<String>().expect("a message");
            assert_eq!(message, &format!("made to panic at {point:?}"));
        }
    }

    struct WakeFlag(AtomicBool);

    impl Wake for WakeFlag {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Release);
        }
    }

    /// The cancel comes before `tp-scan` has looked at anything, and the search never returns.
    #[test]
    fn a_cancel_ends_an_ask_while_the_folders_are_searched() {
        let folder = tempfile::tempdir().unwrap();
        let (go, gate) = mpsc::channel::<()>();
        let (end_search, search_gate) = mpsc::channel::<()>();
        let (gate, search_gate) = (Mutex::new(gate), Mutex::new(search_gate));
        let hold = |gate: &Mutex<mpsc::Receiver<()>>| {
            let _ = gate.lock().unwrap_or_else(PoisonError::into_inner).recv();
        };
        let cancel = CancelHandle::new();
        let scanner = scanner_with_hook(&folder, move |point| match point {
            HookPoint::BeforeDriving => hold(&gate),
            HookPoint::BeforeSearch => hold(&search_gate),
            HookPoint::TakingJobs => {}
        })
        .with_cancel(cancel.clone());
        let mut database = Database::new();
        let mut scan = scanner.scan(&mut database);
        let woken = Arc::new(WakeFlag(AtomicBool::new(false)));
        let waker = Waker::from(Arc::clone(&woken));
        let polled = Pin::new(&mut scan).poll_next(&mut Context::from_waker(&waker));
        assert!(polled.is_pending(), "{polled:?}");

        cancel.cancel();
        go.send(()).unwrap();
        let start = Instant::now();
        while !woken.0.load(Ordering::Acquire) {
            assert!(start.elapsed() < STEP_TIMEOUT, "the task is never woken");
            thread::sleep(Duration::from_millis(1));
        }
        let polled = Pin::new(&mut scan).poll_next(&mut Context::from_waker(&waker));
        assert_eq!(polled, Poll::Ready(None));
        drop(end_search);
    }
}
