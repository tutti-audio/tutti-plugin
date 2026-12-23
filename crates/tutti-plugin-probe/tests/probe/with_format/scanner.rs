//! [`Scanner`]: the whole scan as an app runs it.

use std::fs;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::thread;

use tutti_plugin_db::{Database, FailureKind, Status};
use tutti_plugin_probe::{CancelHandle, Limits, Scanned, Scanner};
use tutti_plugin_scan::now;

use crate::support::{
    CHILD, Fixture, HANG_GUARD, Tree, attempts, fixture, formats, lock_is_held, until,
};

/// The folder the plugins of a test are in.
fn plugins(fx: &Fixture) -> PathBuf {
    fx.path("plugins")
}

fn scanner(fx: &Fixture) -> Scanner {
    Scanner::new(CHILD, fx.dir.path())
        .unwrap()
        .with_folder(plugins(fx))
        .with_limits(Limits {
            timeout: HANG_GUARD,
            ..fx.prober.limits
        })
}

/// Runs a scan to its end, and answers its first step's count and the other steps.
fn scan(scanner: &Scanner, database: &mut Database) -> (usize, Vec<Scanned>) {
    let mut steps: Vec<Scanned> = scanner.scan(database).collect();
    let Scanned::Folders { files } = steps.remove(0) else {
        panic!("the folders come first: {steps:?}");
    };
    (files, steps)
}

#[test]
fn a_scan_records_every_plugin_and_opens_none_again() {
    for format in formats() {
        let fx = fixture();
        let tree = Tree::new(plugins(&fx));
        let good = tree.test_plugin(format, "good");
        let crasher = tree.fault(format, "crasher", "segfault");
        let mut database = Database::new();

        let (files, steps) = scan(&scanner(&fx), &mut database);
        assert_eq!(files, 2);
        assert!(steps.len() >= 2, "{steps:?}");
        let record =
            |database: &Database, path| database.get(path).expect("a record").status.clone();
        assert!(matches!(
            record(&database, &good.file.path),
            Status::Listed(_)
        ));
        let Status::Failed(failure) = record(&database, &crasher.file.path) else {
            panic!("a crash is a failure: {database:?}");
        };
        assert!(
            matches!(failure.kind, FailureKind::Crashed(_)),
            "{failure:?}"
        );
        assert!(fx.extensions().is_empty(), "nothing is left to take up");

        assert_eq!(scan(&scanner(&fx), &mut database), (0, vec![]));

        crasher.become_test_plugin();
        good.remove();
        let (files, _) = scan(&scanner(&fx), &mut database);
        assert_eq!(files, 1, "the file that changed");
        assert!(database.get(&good.file.path).is_none(), "a removed file");
        let changed = record(&database, &crasher.file.path);
        assert!(matches!(changed, Status::Listed(_)), "{changed:?}");
    }
}

/// The app stopped before it saved the step: the next scan has it again without opening the file.
#[test]
fn a_step_that_was_not_saved_is_taken_up_by_the_next_scan() {
    for format in formats() {
        let fx = fixture();
        let plugin = Tree::new(plugins(&fx)).test_plugin(format, "own");
        let mut lost = Database::new();
        let scanner = scanner(&fx);
        let mut steps = scanner.scan(&mut lost);
        assert_eq!(steps.next(), Some(Scanned::Folders { files: 1 }));
        assert_eq!(steps.left(), 1);
        assert!(matches!(
            steps.next(),
            Some(Scanned::File { result: Ok(_), .. })
        ));
        assert_eq!(steps.left(), 0);
        drop(steps);

        let mut database = Database::new();
        assert_eq!(scan(&scanner, &mut database), (0, vec![]));
        assert!(database.get(&plugin.file.path).is_some());
        assert!(fx.extensions().is_empty());
    }
}

/// What another build of the app left is no frame of this one's: it says nothing of a plugin, so the scan deletes it.
#[test]
fn an_attempt_of_another_build_is_deleted_and_its_file_opened() {
    for format in formats() {
        let fx = fixture();
        let plugin = Tree::new(plugins(&fx)).test_plugin(format, "own");
        let attempt = fx
            .dir
            .new_attempt(&plugin.file, now(), false, HANG_GUARD)
            .unwrap();
        let part = |extension| fx.dir.path().join(format!("{}.{extension}", attempt.id));
        fs::write(part("input"), b"another build's").unwrap();
        fs::write(part("lock"), b"").unwrap();
        let mut database = Database::new();
        let (files, _) = scan(&scanner(&fx), &mut database);
        assert_eq!(files, 1);
        assert!(database.get(&plugin.file.path).is_some());
        assert!(fx.extensions().is_empty(), "{:?}", fx.extensions());
    }
}

/// A scanner starts with no folder: a scan then finds nothing, and removes nothing either.
#[test]
fn a_scan_of_no_folder_leaves_the_database() {
    for format in formats() {
        let fx = fixture();
        let plugin = Tree::new(plugins(&fx)).test_plugin(format, "own");
        let mut database = Database::new();
        scan(&scanner(&fx), &mut database);
        plugin.remove();
        let nowhere = Scanner::new(CHILD, fx.dir.path()).unwrap();
        assert_eq!(scan(&nowhere, &mut database), (0, vec![]));
        assert!(database.get(&plugin.file.path).is_some());
    }
}

#[test]
fn cancel_ends_a_scan_that_waits_for_a_plugin_and_blames_nobody() {
    for format in formats() {
        let fx = fixture();
        let tree = Tree::new(plugins(&fx));
        let never = format!("wait-for-file({})", fx.path("never").display());
        tree.fault(format, "waits", &never);
        tree.fault(format, "behind", &never);
        let cancel = CancelHandle::new();
        let scanner = scanner(&fx)
            .with_parallel(NonZeroUsize::MIN)
            .with_cancel(cancel.clone());
        let cancelling = thread::spawn({
            let dir = fx.dir.clone();
            move || {
                until("the child in the plugin", || {
                    attempts(&dir).iter().any(|a| lock_is_held(&dir, a.id))
                });
                cancel.cancel();
            }
        });
        let mut database = Database::new();
        let mut steps = scanner.scan(&mut database);
        assert_eq!(steps.next(), Some(Scanned::Folders { files: 2 }));
        assert_eq!(steps.next(), None);
        assert_eq!(steps.left(), 2);
        drop(steps);
        cancelling.join().unwrap();
        assert!(fx.extensions().is_empty(), "{:?}", fx.extensions());
        assert!(database.is_empty());
        // The handle stays cancelled: the scanner's next scan does nothing.
        assert_eq!(scanner.scan(&mut database).next(), None);
    }
}
