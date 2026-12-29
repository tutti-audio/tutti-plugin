//! [`Scanner`]: the whole scan as an app runs it.

use std::fs::{self, File};
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use tempfile::TempDir;
use tutti_plugin_scan::tutti_plugin_db::{Database, FailureKind, FileRecord, PluginRecord, Status};
use tutti_plugin_scan::{CancelHandle, Limits, PresetsError, Scanned, Scanner};

use crate::tree::{HANG_GUARD, Plugin, Tree, formats, until};

/// The scanner's child, as cargo built it for these tests.
const CHILD: &str = env!("CARGO_BIN_EXE_tutti-plugin-scan");

/// A temporary folder for the plugins and the scanner's state.
struct Fixture {
    folder: TempDir,
}

fn fixture() -> Fixture {
    Fixture {
        folder: tempfile::tempdir().unwrap(),
    }
}

impl Fixture {
    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn state(&self) -> PathBuf {
        self.path("state")
    }

    /// The files of the state folder, by their extensions.
    fn extensions(&self) -> Vec<String> {
        let mut found: Vec<String> = fs::read_dir(self.state())
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_type().unwrap().is_file())
            .map(|entry| {
                let name = entry.file_name().into_string().unwrap();
                name.split_once('.')
                    .map_or(name.clone(), |(_, ext)| ext.to_owned())
            })
            .collect();
        found.sort();
        found
    }

    /// Whether a running child holds the lock of its attempt.
    fn a_child_holds_a_lock(&self) -> bool {
        fs::read_dir(self.state()).unwrap().any(|entry| {
            let path = entry.unwrap().path();
            path.extension().is_some_and(|ext| ext == "lock")
                && File::options()
                    .read(true)
                    .write(true)
                    .open(path)
                    .is_ok_and(|lock| lock.try_lock().is_err())
        })
    }
}

/// The record of `plugin`, found by its file's name: the database holds its path with the links resolved.
fn record_of<'a>(database: &'a Database, plugin: &Plugin) -> Option<&'a FileRecord> {
    database
        .records()
        .find(|record| record.file.path.file_name() == plugin.path.file_name())
}

/// What the database says of `plugin`'s file.
fn status_of(database: &Database, plugin: &Plugin) -> Status {
    record_of(database, plugin)
        .expect("a record")
        .status
        .clone()
}

/// The folder the plugins of a test are in.
fn plugins(fx: &Fixture) -> PathBuf {
    fx.path("plugins")
}

fn scanner(fx: &Fixture) -> Scanner {
    Scanner::new(CHILD, fx.state())
        .unwrap()
        .with_folder(plugins(fx))
        .with_limits(Limits {
            // A file that loads takes however long a loaded machine takes: the limit is for a hang.
            timeout: HANG_GUARD,
            alone_factor: NonZeroU32::MIN,
            kill_timeout: Duration::from_secs(30),
            ..Limits::default()
        })
}

/// Runs a scan to its end, and answers its first step's count and the other steps.
fn scan(scanner: &Scanner, database: &mut Database) -> (usize, Vec<Scanned>) {
    let mut steps: Vec<Scanned> = scanner.scan(database).into_iter().collect();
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
        assert!(matches!(status_of(&database, &good), Status::Listed(_)));
        let Status::Failed(failure) = status_of(&database, &crasher) else {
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
        assert!(record_of(&database, &good).is_none(), "a removed file");
        let changed = status_of(&database, &crasher);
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
        assert_eq!(steps.wait_next(), Some(Scanned::Folders { files: 1 }));
        assert_eq!(steps.remaining(), 1);
        assert!(matches!(
            steps.wait_next(),
            Some(Scanned::File { result: Ok(_), .. })
        ));
        assert_eq!(steps.remaining(), 0);
        drop(steps);

        let mut database = Database::new();
        assert_eq!(scan(&scanner, &mut database), (0, vec![]));
        assert!(record_of(&database, &plugin).is_some());
        assert!(fx.extensions().is_empty());
    }
}

/// What another build of the app left is no frame of this one's: it says nothing of a plugin, so the scan deletes it.
#[test]
fn an_attempt_of_another_build_is_deleted_and_its_file_opened() {
    for format in formats() {
        let fx = fixture();
        let plugin = Tree::new(plugins(&fx)).test_plugin(format, "own");
        let scanner = scanner(&fx);
        let part = |extension| {
            fx.state()
                .join(format!("000000000000000000000000000000a1.{extension}"))
        };
        fs::write(part("input"), b"another build's").unwrap();
        fs::write(part("lock"), b"").unwrap();
        let mut database = Database::new();
        let (files, _) = scan(&scanner, &mut database);
        assert_eq!(files, 1);
        assert!(record_of(&database, &plugin).is_some());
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
        let nowhere = Scanner::new(CHILD, fx.state()).unwrap();
        assert_eq!(scan(&nowhere, &mut database), (0, vec![]));
        assert!(record_of(&database, &plugin).is_some());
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
        let mut database = Database::new();
        let mut steps = scanner.scan(&mut database);
        assert_eq!(steps.wait_next(), Some(Scanned::Folders { files: 2 }));
        thread::scope(|scope| {
            scope.spawn(|| {
                until("the child in the plugin", || fx.a_child_holds_a_lock());
                cancel.cancel();
            });
            assert_eq!(steps.wait_next(), None);
        });
        assert_eq!(steps.remaining(), 2);
        drop(steps);
        assert!(fx.extensions().is_empty(), "{:?}", fx.extensions());
        assert!(database.is_empty());
        // The handle stays cancelled: the scanner's next scan does nothing.
        assert_eq!(scanner.scan(&mut database).wait_next(), None);
    }
}

/// A database with one Audio Unit that no system has.
fn with_a_unit() -> Database {
    let mut database = Database::new();
    database.set_registered([PluginRecord {
        id: "au:aufx/none/none".parse().unwrap(),
        name: "None".to_owned(),
        vendor: None,
        version: None,
        url: None,
        description: None,
        tags: Vec::new(),
        replaces: Vec::new(),
    }]);
    database
}

#[test]
fn the_presets_of_a_plugin_whose_child_does_not_start_are_not_its_failure() {
    let fx = fixture();
    let scanner = Scanner::new(fx.path("no-such-program"), fx.path("state")).unwrap();
    let database = with_a_unit();
    let answer = scanner.presets(&database.plugins().next().unwrap()).wait();
    assert!(
        matches!(answer, Err(PresetsError::NotScanned(_))),
        "{answer:?}"
    );
}

#[cfg(not(target_os = "macos"))]
#[test]
fn a_system_without_audio_units_cannot_ask_one_for_its_presets() {
    let fx = fixture();
    let scanner = Scanner::new(CHILD, fx.path("state")).unwrap();
    let database = with_a_unit();
    let answer = scanner.presets(&database.plugins().next().unwrap()).wait();
    assert!(
        matches!(
            answer,
            Err(PresetsError::Failed {
                kind: FailureKind::Incompatible,
                ..
            })
        ),
        "{answer:?}"
    );
}
