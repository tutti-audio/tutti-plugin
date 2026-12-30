//! A [`Scan`] that is awaited, and what goes on while nobody asks it.

use std::future::{Future, poll_fn};
use std::num::NonZeroU32;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::Duration;

use tempfile::TempDir;
use tutti_plugin_scan::futures_core::Stream;
use tutti_plugin_scan::tutti_plugin_db::{Database, FailureKind, Format, Status};
use tutti_plugin_scan::{CancelHandle, Limits, Scan, Scanned, Scanner};

use crate::tree::{Plugin, Tree, formats, until};

/// The scanner's child, as cargo built it for these tests.
const CHILD: &str = env!("CARGO_BIN_EXE_tutti-plugin-scan");

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// The next step, awaited as an executor does.
fn next(scan: &mut Scan<'_>) -> Option<Scanned> {
    let mut step = poll_fn(|cx| Pin::new(&mut *scan).poll_next(cx));
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        match Pin::new(&mut step).poll(&mut cx) {
            Poll::Ready(step) => return step,
            Poll::Pending => thread::park(),
        }
    }
}

/// A folder with one plugin that hangs when it is loaded, and a scanner of it with `timeout`.
fn hanging(
    folder: &TempDir,
    format: tutti_plugin_scan::tutti_plugin_db::Format,
    timeout: Duration,
) -> (Plugin, Scanner) {
    let plugins = folder.path().join("plugins");
    let plugin = Tree::new(&plugins).fault(format, "hangs", "hang");
    let scanner = Scanner::new(CHILD, folder.path().join("state"))
        .unwrap()
        .with_folder(plugins)
        .with_limits(Limits {
            timeout,
            alone_factor: NonZeroU32::MIN,
            kill_timeout: Duration::from_secs(30),
            ..Limits::default()
        });
    (plugin, scanner)
}

/// Whether a running child holds the lock of its attempt.
fn a_child_runs(folder: &TempDir) -> bool {
    std::fs::read_dir(folder.path().join("state")).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            let path = entry.path();
            path.extension().is_some_and(|ext| ext == "lock")
                && std::fs::File::options()
                    .read(true)
                    .write(true)
                    .open(path)
                    .is_ok_and(|lock| lock.try_lock().is_err())
        })
    })
}

/// Takes the first step, then asks once more without waiting, which starts the child.
fn start(scan: &mut Scan<'_>) {
    assert!(matches!(next(scan), Some(Scanned::Folders { files: 1 })));
    assert_eq!(scan.try_next(), None);
    assert!(!scan.is_finished());
}

/// The sleep is the point: nothing may ask the scan while its child passes the limit. Asked once
/// afterwards, it has the result already, which a scan that killed only when asked would not. It
/// ends before the child would end itself, at twice the limit and five seconds.
#[test]
fn a_child_past_its_limit_is_killed_while_nobody_asks() {
    let limit = Duration::from_secs(8);
    for format in formats() {
        let folder = tempfile::tempdir().unwrap();
        let (_plugin, scanner) = hanging(&folder, format, limit);
        let mut database = Database::new();
        let mut scan = scanner.scan(&mut database);
        start(&mut scan);
        thread::sleep(Duration::from_secs(14));
        let step = scan.try_next();
        let Some(Scanned::File { result, .. }) = step else {
            panic!("the file's step is there: {step:?}");
        };
        assert!(
            matches!(
                &result,
                Ok(Status::Failed(failure))
                    if matches!(failure.kind, FailureKind::TimedOut { .. })
            ) || matches!(&result, Ok(Status::Suspected(_))),
            "{result:?}"
        );
    }
}

#[test]
fn dropping_a_scan_leaves_no_child() {
    for format in formats() {
        let folder = tempfile::tempdir().unwrap();
        let (_plugin, scanner) = hanging(&folder, format, Duration::from_secs(600));
        let mut database = Database::new();
        let mut scan = scanner.scan(&mut database);
        start(&mut scan);
        until("the child", || a_child_runs(&folder));
        drop(scan);
        assert!(!a_child_runs(&folder), "{format}");
    }
}

/// A wait with a limit returns without a step while the one file is being opened, and says that the
/// scan has ended once it has.
#[test]
fn a_wait_with_a_limit_tells_no_step_yet_from_no_step_ever() {
    for format in formats() {
        let folder = tempfile::tempdir().unwrap();
        let (_plugin, scanner) = hanging(&folder, format, Duration::from_secs(600));
        let cancel = CancelHandle::new();
        let scanner = scanner.with_cancel(cancel.clone());
        let mut database = Database::new();
        let mut scan = scanner.scan(&mut database);
        assert_eq!(
            scan.wait_next_timeout(Duration::MAX),
            Ok(Scanned::Folders { files: 1 })
        );
        // The child hangs until its limit, far past this one.
        assert_eq!(
            scan.wait_next_timeout(Duration::from_millis(1)),
            Err(RecvTimeoutError::Timeout)
        );
        assert!(!scan.is_finished());
        cancel.cancel();
        // The limit only guards a hang.
        assert_eq!(
            scan.wait_next_timeout(Duration::from_secs(120)),
            Err(RecvTimeoutError::Disconnected),
            "{format}"
        );
        assert!(scan.is_finished());
    }
}

/// A wait of no time takes the steps that are there, so a loop of them gets the next one.
#[test]
fn waits_of_no_time_reach_the_next_step() {
    for format in formats() {
        let folder = tempfile::tempdir().unwrap();
        let plugins = folder.path().join("plugins");
        let _plugin = Tree::new(&plugins).test_plugin(format, "own");
        let scanner = Scanner::new(CHILD, folder.path().join("state"))
            .unwrap()
            .with_folder(plugins);
        let mut database = Database::new();
        let mut scan = scanner.scan(&mut database);
        let mut step = None;
        until("the folders", || {
            step = scan.wait_next_timeout(Duration::ZERO).ok();
            step.is_some()
        });
        assert_eq!(step, Some(Scanned::Folders { files: 1 }), "{format}");
    }
}

/// A wait that blocks takes a polling task's place. When it gives up, the task is woken, and polls
/// again.
#[test]
fn a_task_is_woken_after_a_wait_that_gave_up() {
    for format in formats() {
        let folder = tempfile::tempdir().unwrap();
        let (_plugin, scanner) = hanging(&folder, format, Duration::from_secs(600));
        let cancel = CancelHandle::new();
        let scanner = scanner.with_cancel(cancel.clone());
        let mut database = Database::new();
        let mut scan = scanner.scan(&mut database);
        assert!(matches!(next(&mut scan), Some(Scanned::Folders { .. })));
        let woken = Arc::new(Woken(AtomicBool::new(false), thread::current()));
        let waker = Waker::from(Arc::clone(&woken));
        let polled = Pin::new(&mut scan).poll_next(&mut Context::from_waker(&waker));
        assert!(polled.is_pending(), "{polled:?}");
        assert_eq!(
            scan.wait_next_timeout(Duration::from_millis(1)),
            Err(RecvTimeoutError::Timeout)
        );
        assert!(woken.0.load(Ordering::Acquire), "{format}");
        cancel.cancel();
        assert_eq!(scan.wait_next(), None);
    }
}

/// Says when it is woken, and wakes the thread that waits for that.
struct Woken(AtomicBool, Thread);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Release);
        self.1.unpark();
    }
}

/// A poll that answers "pending" and is given up, whose file's result then comes, and a scan that is
/// dropped without asking again: the app has not had the result, so the next scan has it, without
/// opening the file.
#[test]
fn a_result_the_app_has_not_had_is_not_marked_saved() {
    for format in formats() {
        let folder = tempfile::tempdir().unwrap();
        let plugins = folder.path().join("plugins");
        let plugin = Tree::new(&plugins).test_plugin(format, "own");
        let scanner = Scanner::new(CHILD, folder.path().join("state"))
            .unwrap()
            .with_folder(plugins);
        let mut lost = Database::new();
        let mut scan = scanner.scan(&mut lost);
        assert!(matches!(
            next(&mut scan),
            Some(Scanned::Folders { files: 1 })
        ));
        let woken = Arc::new(Woken(AtomicBool::new(false), thread::current()));
        {
            let waker = Waker::from(Arc::clone(&woken));
            let mut step = poll_fn(|cx| Pin::new(&mut scan).poll_next(cx));
            let polled = Pin::new(&mut step).poll(&mut Context::from_waker(&waker));
            assert!(polled.is_pending(), "{polled:?}");
        }
        // Woken: the result is there.
        until("the result", || woken.0.load(Ordering::Acquire));
        drop(scan);

        let mut database = Database::new();
        let mut scan = scanner.scan(&mut database);
        assert_eq!(
            scan.wait_next(),
            Some(Scanned::Folders { files: 0 }),
            "{format}"
        );
        assert_eq!(scan.wait_next(), None);
        drop(scan);
        assert!(
            database
                .records()
                .any(|record| record.file.path.file_name() == plugin.path.file_name()),
            "{format}: {database:?}"
        );
    }
}

/// A look that does not wait, between a task's poll and the answer, does not take the task's place.
#[test]
fn a_look_that_does_not_wait_keeps_the_tasks_waker() {
    for format in formats() {
        let folder = tempfile::tempdir().unwrap();
        let (_plugin, scanner) = hanging(&folder, format, Duration::from_secs(2));
        let mut database = Database::new();
        let mut scan = scanner.scan(&mut database);
        assert!(matches!(
            next(&mut scan),
            Some(Scanned::Folders { files: 1 })
        ));
        let woken = Arc::new(Woken(AtomicBool::new(false), thread::current()));
        let waker = Waker::from(Arc::clone(&woken));
        let polled = Pin::new(&mut scan).poll_next(&mut Context::from_waker(&waker));
        assert!(polled.is_pending(), "{polled:?}");
        assert_eq!(scan.try_next(), None);
        until("the task's wake", || woken.0.load(Ordering::Acquire));
    }
}

/// How many files of attempts the scanner's state holds.
fn attempts(folder: &TempDir) -> usize {
    std::fs::read_dir(folder.path().join("state"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "lock"))
        .count()
}

/// A scanner of a folder with one plugin named `name`, which crashes when it is loaded if `name`
/// is "crasher".
fn one(folder: &TempDir, format: Format, name: &str) -> Scanner {
    let plugins = folder.path().join("plugins");
    let tree = Tree::new(&plugins);
    match name {
        "crasher" => tree.fault(format, name, "segfault"),
        _ => tree.test_plugin(format, name),
    };
    Scanner::new(CHILD, folder.path().join("state"))
        .unwrap()
        .with_folder(plugins)
}

/// The last step counts as saved when a scan that has ended is dropped: not by the ask that says it
/// has ended, and not by a panic's drop.
#[test]
fn the_last_step_is_saved_by_the_drop_of_a_scan_that_ended() {
    for format in formats() {
        let folder = tempfile::tempdir().unwrap();
        let scanner = one(&folder, format, "own");
        let mut database = Database::new();
        let mut scan = scanner.scan(&mut database);
        assert!(matches!(
            scan.wait_next(),
            Some(Scanned::Folders { files: 1 })
        ));
        assert!(matches!(scan.wait_next(), Some(Scanned::File { .. })));
        assert_eq!(scan.wait_next(), None);
        assert_eq!(scan.try_next(), None);
        assert_eq!(attempts(&folder), 1, "{format}: no ask saved it");
        drop(scan);
        assert_eq!(attempts(&folder), 0, "{format}");
    }
}

#[test]
fn a_panic_saves_nothing() {
    for format in formats() {
        let folder = tempfile::tempdir().unwrap();
        let scanner = one(&folder, format, "own");
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut database = Database::new();
            let mut scan = scanner.scan(&mut database);
            while scan.wait_next().is_some() {}
            panic!("the app's save failed");
        }));
        assert!(unwound.is_err());
        assert_eq!(attempts(&folder), 1, "{format}");
    }
}

/// What is not counted as saved is put into the database a second time, which changes nothing: a
/// crash is not counted twice.
#[test]
fn a_result_put_into_the_database_again_changes_nothing() {
    for format in formats() {
        for steps in [1, 2] {
            let folder = tempfile::tempdir().unwrap();
            let scanner = one(&folder, format, "crasher");
            let mut database = Database::new();
            let mut scan = scanner.scan(&mut database);
            assert!(matches!(
                scan.wait_next(),
                Some(Scanned::Folders { files: 1 })
            ));
            for _ in 0..steps {
                assert!(matches!(scan.wait_next(), Some(Scanned::File { .. })));
            }
            drop(scan);
            let saved = database.clone();

            let mut scan = scanner.scan(&mut database);
            assert!(matches!(scan.wait_next(), Some(Scanned::Folders { .. })));
            assert_eq!(scan.database(), &saved, "{format}, after {steps}");
        }
    }
}

/// The first sighting of a crash is to be saved before the file is opened again to confirm it. The
/// sleep is the point: nothing asks the scan while it could open the file.
#[test]
fn a_file_is_not_opened_again_before_the_next_ask() {
    for format in formats() {
        let folder = tempfile::tempdir().unwrap();
        let scanner = one(&folder, format, "crasher");
        let mut database = Database::new();
        let mut scan = scanner.scan(&mut database);
        assert!(matches!(
            scan.wait_next(),
            Some(Scanned::Folders { files: 1 })
        ));
        assert!(matches!(scan.wait_next(), Some(Scanned::File { .. })));
        thread::sleep(Duration::from_millis(500));
        assert_eq!(attempts(&folder), 1, "{format}");
    }
}

/// What the app did not save is judged the same when the next scan takes it up: how the child ended
/// is on disk.
#[test]
fn a_crash_that_was_not_saved_is_taken_up_as_a_crash() {
    for format in formats() {
        let folder = tempfile::tempdir().unwrap();
        let scanner = one(&folder, format, "crasher");
        let mut lost = Database::new();
        let mut scan = scanner.scan(&mut lost);
        assert!(matches!(
            scan.wait_next(),
            Some(Scanned::Folders { files: 1 })
        ));
        assert!(matches!(scan.wait_next(), Some(Scanned::File { .. })));
        drop(scan);

        let mut database = Database::new();
        let mut scan = scanner.scan(&mut database);
        assert!(matches!(scan.wait_next(), Some(Scanned::Folders { .. })));
        let status = &scan.database().records().next().expect("a record").status;
        assert!(
            matches!(status, Status::Suspected(failure)
                if matches!(failure.kind, FailureKind::Crashed(_))),
            "{format}: {status:?}"
        );
    }
}

/// A crash is confirmed by runs that each end before they save it, as by a scan left to end: what
/// each takes up from the one before is the crash it was.
#[test]
fn a_crash_is_confirmed_by_runs_that_end_before_they_save_it() {
    for format in formats() {
        let folder = tempfile::tempdir().unwrap();
        let scanner = one(&folder, format, "crasher");
        // What the app has on disk: it saves after the first step, then ends.
        let mut saved = Database::new();
        for _ in 0..4 {
            let mut database = saved.clone();
            let mut scan = scanner.scan(&mut database);
            assert!(matches!(scan.wait_next(), Some(Scanned::Folders { .. })));
            saved = scan.database().clone();
            scan.wait_next();
        }
        let status = &saved.records().next().expect("a record").status;
        assert!(matches!(status, Status::Failed(_)), "{format}: {status:?}");
    }
}
