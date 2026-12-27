//! [`Scan`]: a scan in progress.

use std::any::Any;
use std::fmt;
use std::iter::FusedIterator;
use std::panic;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};

use futures_core::Stream;
use futures_core::stream::FusedStream;
use tutti_plugin_db::{Database, DiffEntry, Skipped, Status};

use crate::driver::{Driver, Search};
use crate::{Job, NotRecorded, Pending, ScanJob, Scanner, scan_jobs};

/// A scan in progress, made by [`Scanner::scan`]: a [`Stream`] of its steps.
///
/// Await the steps, or take them one at a time with [`recv`](Self::recv), which blocks, or with a
/// `for` loop. A scan does nothing until you ask for its first step.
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
/// [`recv`](Self::recv) that saves after each step keeps the results.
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
/// while let Some(_step) = scan.recv() {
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
    progress: Progress,
    /// What the last step put in the database.
    unsaved: Vec<Pending>,
    skipped: Vec<Skipped>,
    remaining: usize,
}

/// How far a scan has got.
#[derive(Debug)]
enum Progress {
    NotStarted,
    Searching(Driver),
    Scanning(Driver),
    Ended,
}

/// One step of a [`Scan`].
///
/// # Examples
///
/// Showing progress:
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
struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

impl<'a> Scan<'a> {
    pub(crate) fn new(scanner: Scanner, database: &'a mut Database) -> Scan<'a> {
        Scan {
            scanner,
            database,
            progress: Progress::NotStarted,
            unsaved: Vec::new(),
            skipped: Vec::new(),
            remaining: 0,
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
    /// # Examples
    ///
    /// Saving after each step, before the next is asked for:
    ///
    /// ```no_run
    /// # fn save(_: &tutti_plugin_scan::tutti_plugin_db::Database) {}
    /// # fn example(scan: &mut tutti_plugin_scan::Scan<'_>) {
    /// while let Some(_step) = scan.recv() {
    ///     save(scan.database());
    /// }
    /// # }
    /// ```
    pub fn recv(&mut self) -> Option<Scanned> {
        let waker = Waker::from(Arc::new(Unpark(thread::current())));
        loop {
            if let Poll::Ready(step) = self.poll_step(Some(&waker)) {
                return step;
            }
            thread::park();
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
        matches!(self.progress, Progress::Ended)
    }

    fn end(&mut self) -> Poll<Option<Scanned>> {
        self.progress = Progress::Ended;
        Poll::Ready(None)
    }

    /// Passes a thread's panic on. Nothing counts as saved by it.
    fn unwind(&mut self, panic: Box<dyn Any + Send>) -> ! {
        self.progress = Progress::Ended;
        self.unsaved.clear();
        panic::resume_unwind(panic)
    }

    fn poll_step(&mut self, waker: Option<&Waker>) -> Poll<Option<Scanned>> {
        let cancel = &self.scanner.prober.cancel;
        loop {
            match &self.progress {
                Progress::NotStarted => {
                    if cancel.is_cancelled() {
                        return self.end();
                    }
                    self.progress = Progress::Searching(Driver::start(
                        &self.scanner.prober,
                        self.scanner.folders.clone(),
                        self.scanner.registered,
                        self.database.clone(),
                    ));
                }
                Progress::Searching(driver) => {
                    let (panic, search) = {
                        let mut exchange = driver.exchange();
                        // Before the flag is read: a cancel after that wakes this.
                        if let Some(waker) = waker {
                            exchange.waker = Some(waker.clone());
                        }
                        (exchange.panic.take(), exchange.search.take())
                    };
                    if let Some(panic) = panic {
                        self.unwind(panic);
                    }
                    let search = match search {
                        _ if self.scanner.prober.cancel.is_cancelled() => return self.end(),
                        None => return Poll::Pending,
                        Some(None) => return self.end(),
                        Some(Some(search)) => search,
                    };
                    return Poll::Ready(Some(self.apply(*search)));
                }
                Progress::Scanning(driver) => {
                    let (panic, finished, is_ended) = {
                        let mut exchange = driver.exchange();
                        let finished = exchange.finished.pop_front();
                        let is_step = finished.as_ref().is_some_and(|output| {
                            output.pending.outcome().result != Err(NotRecorded::Cancelled)
                        });
                        if is_step {
                            // The next step is handed out: the last is saved.
                            exchange.saved.append(&mut self.unsaved);
                        }
                        let is_ended = finished.is_none() && exchange.is_ended;
                        if finished.is_none() && !exchange.is_ended {
                            exchange.is_asked = true;
                            if let Some(waker) = waker {
                                exchange.waker = Some(waker.clone());
                            }
                        }
                        (exchange.panic.take(), finished, is_ended)
                    };
                    if let Some(panic) = panic {
                        self.unwind(panic);
                    }
                    driver.nudge();
                    if is_ended {
                        return self.end();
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
                        driver.exchange().saved.push(output.pending);
                        continue;
                    }
                    return Poll::Ready(Some(self.file(output.pending)));
                }
                Progress::Ended => return Poll::Ready(None),
            }
        }
    }

    /// The step of a child's result.
    fn file(&mut self, pending: Pending) -> Scanned {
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
        self.fold(pending);
        Scanned::File { path, result }
    }

    /// The first step: what the search found, put in the database, and the jobs that follow.
    fn apply(&mut self, search: Search) -> Scanned {
        for pending in search.recovered {
            self.fold(pending);
        }
        self.skipped.clone_from(&search.result.skipped);
        let entries = search.result.diff(self.database);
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
        if let Some(plugins) = search.registered {
            self.database.set_registered(plugins);
        }
        let jobs: Vec<ScanJob> = scan_jobs(&entries, &self.scanner.prober.policy).collect();
        self.remaining = jobs.len();
        let jobs = jobs
            .into_iter()
            .map(|job| Job::Scan(Box::new(job)))
            .collect();
        let Progress::Searching(driver) = std::mem::replace(&mut self.progress, Progress::Ended)
        else {
            unreachable!("only a search is applied");
        };
        driver.exchange().jobs = Some(jobs);
        driver.nudge();
        self.progress = Progress::Scanning(driver);
        Scanned::Folders {
            files: self.remaining,
        }
    }

    /// Puts what `pending` says in the database.
    fn fold(&mut self, pending: Pending) {
        if let Ok(verdict) = &pending.outcome().result {
            // A record the scan made is valid.
            let _ = self.database.insert(verdict.record.clone());
        }
        self.unsaved.push(pending);
    }
}

impl Stream for Scan<'_> {
    type Item = Scanned;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Scanned>> {
        self.poll_step(Some(cx.waker()))
    }
}

/// A scan that has ended has given its last step, which counts as saved now.
impl Drop for Scan<'_> {
    fn drop(&mut self) {
        if !self.is_finished() || thread::panicking() {
            return;
        }
        for pending in self.unsaved.drain(..) {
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
        self.0.recv()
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
    use crate::prober::{Hook, Point};

    const LIMIT: Duration = Duration::from_secs(30);

    /// A scanner of an empty folder, whose threads call `hook`.
    fn scanner(folder: &TempDir, hook: impl Fn(Point) + Send + Sync + 'static) -> Scanner {
        let mut scanner = Scanner::new("no program", folder.path().join("state"))
            .unwrap()
            .with_folder(folder.path().join("plugins"));
        scanner.prober.hook = Hook(Some(Arc::new(hook)));
        scanner
    }

    #[test]
    fn a_panic_of_a_thread_of_the_scan_is_the_next_looks() {
        for point in [Point::Search, Point::Jobs] {
            let folder = tempfile::tempdir().unwrap();
            let scanner = scanner(&folder, move |reached| {
                assert!(reached != point, "made to panic at {reached:?}");
            });
            let (done, caught) = mpsc::channel();
            thread::spawn(move || {
                let caught = panic::catch_unwind(AssertUnwindSafe(|| {
                    let mut database = Database::new();
                    let mut scan = scanner.scan(&mut database);
                    while scan.recv().is_some() {}
                }));
                let _ = done.send(caught);
            });
            let panic = caught
                .recv_timeout(LIMIT)
                .unwrap_or_else(|_| panic!("{point:?}: the look does not return"))
                .expect_err("the look panics");
            let message = panic.downcast_ref::<String>().expect("a message");
            assert_eq!(message, &format!("made to panic at {point:?}"));
        }
    }

    struct Woken(AtomicBool);

    impl Wake for Woken {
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
        let scanner = scanner(&folder, move |point| match point {
            Point::Drive => hold(&gate),
            Point::Search => hold(&search_gate),
            Point::Jobs => {}
        })
        .with_cancel(cancel.clone());
        let mut database = Database::new();
        let mut scan = scanner.scan(&mut database);
        let woken = Arc::new(Woken(AtomicBool::new(false)));
        let waker = Waker::from(Arc::clone(&woken));
        let polled = Pin::new(&mut scan).poll_next(&mut Context::from_waker(&waker));
        assert!(polled.is_pending(), "{polled:?}");

        cancel.cancel();
        go.send(()).unwrap();
        let start = Instant::now();
        while !woken.0.load(Ordering::Acquire) {
            assert!(start.elapsed() < LIMIT, "the task is never woken");
            thread::sleep(Duration::from_millis(1));
        }
        let polled = Pin::new(&mut scan).poll_next(&mut Context::from_waker(&waker));
        assert_eq!(polled, Poll::Ready(None));
        drop(end_search);
    }
}
