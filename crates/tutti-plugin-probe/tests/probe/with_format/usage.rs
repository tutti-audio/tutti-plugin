//! An app's whole flow, as the crates' guides write it: folders, find, restore, recover, diff, pick, probe, apply and
//! save as each result arrives, over a temporary tree of the format bindings' test plugins and the fault plugin.
//!
//! The app here is a value (`App`) with the functions a real one has: `load`, `save`, `fold` and `start`. Each run
//! of `start` is one launch of the app, and the tests are the launches in order: one that dies after its first
//! result, the restart that adopts it, a launch with nothing to do, and a launch after the user changed the files.

use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;

use tutti_plugin_db::{
    AttemptId, Contents, Crash, Database, DiffEntry, FailureKind, FileRecord, Status,
};
use tutti_plugin_probe::{ChildHandle, Prober};
use tutti_plugin_scan::{
    Folder, Outcome, ScanJob, find_plugin_files, given_up, now, recover, scan_jobs,
};

use crate::support::{Fixture, Plugin, Tree, fixture, formats};

type BoxError = Box<dyn Error + Send + Sync>;

/// The app: where it keeps its cache, which folders it searches and the prober it runs.
struct App {
    cache: PathBuf,
    folders: Vec<Folder>,
    prober: Prober,
}

/// What one launch did, for the test to read.
struct Run {
    db: Database,
    /// The files whose result an earlier launch left, adopted before anything else.
    recovered: Vec<PathBuf>,
    /// The files the policy and the user's requests picked, in the order they were picked.
    picked: Vec<PathBuf>,
    /// The files the policy leaves alone for want of attempts.
    left: Vec<PathBuf>,
    /// The files whose probes ended and were saved, in the order they ended.
    output: Vec<PathBuf>,
}

/// The app's atomic save: a temporary file in the target's directory, synced and persisted over it.
fn save(db: &Database, cache: &Path) -> Result<(), BoxError> {
    let mut tmp =
        tempfile::NamedTempFile::new_in(cache.parent().ok_or("the cache has no parent")?)?;
    serde_json::to_writer(&mut tmp, db)?;
    tmp.as_file().sync_all()?;
    tmp.persist(cache)?;
    Ok(())
}

/// The cache: a missing file starts empty, and so does one that does not decode (set aside, not deleted).
fn load(cache: &Path) -> Result<Database, BoxError> {
    match fs::read(cache) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(db) => Ok(db),
            Err(_) => {
                fs::rename(cache, cache.with_extension("bad"))?;
                Ok(Database::new())
            }
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Database::new()),
        Err(error) => Err(error.into()),
    }
}

/// What `commit` runs: insert the outcome's record, then write the cache.
fn fold(db: &mut Database, outcome: &Outcome, cache: &Path) -> Result<(), BoxError> {
    if let Ok(verdict) = &outcome.result {
        db.insert(verdict.record.clone())?;
    }
    save(db, cache)
}

impl App {
    /// One launch: restore, recover, find, diff, pick, probe and save as each result arrives.
    fn start(&self, rescan_requests: &[PathBuf]) -> Result<Run, BoxError> {
        let mut db = load(&self.cache)?;
        let prober = &self.prober;

        // Attempts an earlier launch left: a result that was not saved.
        let recovered = recover(&prober.dir, now(), &db, &prober.policy);
        assert!(
            recovered.unreadable.is_empty(),
            "{:?}",
            recovered.unreadable
        );
        let mut adopted = Vec::new();
        for pending in recovered.pending {
            adopted.push(pending.outcome().path.clone());
            fold(&mut db, pending.outcome(), &self.cache)?;
            pending.commit().unwrap();
        }

        let found = find_plugin_files(&self.folders);
        assert!(found.skipped.is_empty(), "{:?}", found.skipped);
        let entries = found.diff(&db);
        for entry in &entries {
            match entry {
                DiffEntry::Moved { file, record } => {
                    db.insert(record.moved_to(file))?;
                }
                DiffEntry::Removed(record) => {
                    db.remove(&record.file.path);
                }
                _ => {}
            }
        }
        save(&db, &self.cache)?;

        let picked: Vec<ScanJob> = scan_jobs(&entries, &prober.policy)
            .chain(rescan_requests.iter().filter_map(|path| {
                entries
                    .iter()
                    .find(|entry| entry.path() == path)
                    .and_then(ScanJob::rescan)
            }))
            .collect();
        let left = given_up(&entries, &prober.policy)
            .map(|(record, _)| record.file.path.clone())
            .collect();
        let picked_paths = picked.iter().map(|item| item.file.path.clone()).collect();

        let probes = prober.probe_all(picked);
        let cache = self.cache.clone();
        let worker = thread::spawn(move || -> Result<(Database, Vec<PathBuf>), BoxError> {
            let mut lingering: Vec<ChildHandle> = Vec::new();
            let mut output = Vec::new();
            for result in probes {
                output.push(result.pending.outcome().path.clone());
                fold(&mut db, result.pending.outcome(), &cache)?;
                result.pending.commit().unwrap();
                lingering.extend(result.child_handle);
            }
            lingering.retain_mut(|child_handle| matches!(child_handle.try_wait(), Ok(None)));
            assert!(lingering.is_empty(), "the OS gave no child back");
            Ok((db, output))
        });
        let (db, output) = worker.join().expect("the worker does not panic")?;
        Ok(Run {
            db,
            recovered: adopted,
            picked: picked_paths,
            left,
            output,
        })
    }

    /// A launch that dies after its first result reached it: the result is on disk, and the app has not applied,
    /// saved or committed it. Returns the file and the attempt.
    fn start_and_die(&self) -> (PathBuf, AttemptId) {
        let mut prober = self.prober.clone();
        prober.parallel = std::num::NonZeroUsize::MIN;
        let entries = find_plugin_files(&self.folders).diff(&Database::new());
        let mut probes = prober.probe_all(scan_jobs(&entries, &prober.policy));
        let first = probes.next().expect("a file to probe");
        let died = (
            first.pending.outcome().path.clone(),
            first.pending.outcome().attempt,
        );
        drop(first);
        drop(probes);
        died
    }
}

/// A plugin file's name without its extension.
fn stem(path: &Path) -> &str {
    path.file_stem().unwrap().to_str().unwrap()
}

/// The records of `db` whose files are named `name`, in every format.
fn records_named<'a>(db: &'a Database, name: &str) -> Vec<&'a FileRecord> {
    db.records()
        .filter(|record| stem(&record.file.path) == name)
        .collect()
}

fn contents(record: &FileRecord) -> &Contents {
    match &record.status {
        Status::Listed(contents) => contents,
        other => panic!("{:?} is not listed: {other:?}", record.file.path),
    }
}

struct Files {
    /// `z-good` (an app folder, group 0), `own` and `crasher`, per format.
    app: Vec<Plugin>,
    /// `a-good` and `gone`, per format, in a standard folder (group 1).
    system: Vec<Plugin>,
}

fn build(fx: &Fixture) -> (App, Files) {
    let base = fs::canonicalize(fx.folder.path()).unwrap();
    let (app_dir, system_dir) = (base.join("plugins/app"), base.join("plugins/system"));
    let (app, system) = (Tree::new(&app_dir), Tree::new(&system_dir));
    let mut files = Files {
        app: Vec::new(),
        system: Vec::new(),
    };
    for format in formats() {
        files.app.push(app.fault(format, "z-good", "ok"));
        files.app.push(app.test_plugin(format, "own"));
        files.app.push(app.fault(format, "zz-crasher", "segfault"));
        files.system.push(system.fault(format, "a-good", "ok"));
        files.system.push(system.test_plugin(format, "gone"));
    }
    let mut prober = fx.prober.clone();
    prober.parallel = std::num::NonZeroUsize::new(4).unwrap();
    let app = App {
        cache: base.join("plugins.json"),
        folders: vec![
            Folder {
                path: app_dir,
                group: 0,
                ..Folder::default()
            },
            Folder {
                path: system_dir,
                group: 1,
                ..Folder::default()
            },
        ],
        prober,
    };
    (app, files)
}

fn named<'a>(plugins: &'a [Plugin], name: &str) -> Vec<&'a Plugin> {
    plugins
        .iter()
        .filter(|plugin| stem(&plugin.file.path) == name)
        .collect()
}

fn paths(plugins: &[&Plugin]) -> Vec<PathBuf> {
    let mut paths: Vec<_> = plugins
        .iter()
        .map(|plugin| plugin.file.path.clone())
        .collect();
    paths.sort();
    paths
}

fn sorted(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
    paths.sort();
    paths
}

#[test]
fn an_apps_launches_from_the_first_that_dies_to_a_changed_tree() {
    let fx = fixture();
    let (app, files) = build(&fx);
    let n_formats = formats().len();

    // Launch 1 dies after its first result reached it, before it applied, saved or committed anything.
    let (died_at, died_attempt) = app.start_and_die();
    assert_eq!(stem(&died_at), "own", "the first file in path order");
    assert!(!app.cache.exists());
    assert_eq!(fx.extensions(), ["input", "lock", "result", "state"]);

    // Launch 2: the result is adopted before the search, so the file is not probed again; everything else is new,
    // and the crasher is confirmed alone.
    let run = app.start(&[]).unwrap();
    assert_eq!(run.recovered, std::slice::from_ref(&died_at));
    assert_eq!(run.db.len(), 5 * n_formats);
    assert!(!run.picked.contains(&died_at));
    assert_eq!(run.picked.len(), 5 * n_formats - 1);
    assert_eq!(run.db.get(&died_at).unwrap().attempt, died_attempt);
    assert!(fx.extensions().is_empty(), "every sentinel is committed");
    assert_eq!(
        load(&app.cache).unwrap(),
        run.db,
        "the cache is what the launch ends with"
    );
    for plugin in files.app.iter().chain(&files.system) {
        let record = run
            .db
            .get(&plugin.file.path)
            .expect("a record for every file");
        match stem(&plugin.file.path) {
            "zz-crasher" => {
                let Status::Failed(failure) = &record.status else {
                    panic!("{record:?}")
                };
                assert!(matches!(
                    failure.kind,
                    FailureKind::Crashed(Crash::Signal(_) | Crash::Exit(_))
                ));
                let alone: Vec<bool> = failure
                    .observations
                    .iter()
                    .map(|observations| observations.alone)
                    .collect();
                assert_eq!(alone, [false, true, true]);
            }
            _ => assert!(!contents(record).plugins.is_empty()),
        }
    }
    // The fault plugin's one id is in two folders: the app's own folder wins over the standard one.
    for format in formats() {
        let id = &contents(
            records_named(&run.db, "z-good")
                .into_iter()
                .find(|record| record.file.format == format)
                .unwrap(),
        )
        .plugins[0]
            .id;
        let copies: Vec<&Path> = run
            .db
            .copies(id)
            .map(|copy| copy.record.file.path.as_path())
            .collect();
        let expected: Vec<&Path> = [named(&files.app, "z-good"), named(&files.system, "a-good")]
            .into_iter()
            .flatten()
            .filter(|plugin| plugin.file.format == format)
            .map(|plugin| plugin.file.path.as_path())
            .collect();
        assert_eq!(copies, expected, "{format:?}");
        assert_eq!(run.db.preferred(id).unwrap().record.file.path, expected[0]);
    }

    // Launch 3: nothing changed, so nothing is picked or probed; the crasher is the one file left alone.
    let again = app.start(&[]).unwrap();
    assert!(again.recovered.is_empty());
    assert!(again.picked.is_empty() && again.output.is_empty());
    assert_eq!(sorted(again.left), paths(&named(&files.app, "zz-crasher")));
    assert_eq!(again.db, run.db);

    // The user mends one file (it is a different plugin now), uninstalls one, and asks to rescan another.
    let changed = named(&files.app, "z-good");
    changed
        .iter()
        .for_each(|plugin| plugin.become_test_plugin());
    let removed = named(&files.system, "gone");
    removed.iter().for_each(|plugin| plugin.remove());
    let own = named(&files.app, "own");
    let own_paths = paths(&own);

    // Launch 4: the changed file and the asked one are probed, the removed record is gone, the rest is kept.
    let last = app.start(&own_paths).unwrap();
    let mut expected = paths(&changed);
    expected.extend(own_paths.clone());
    assert_eq!(sorted(last.picked), sorted(expected.clone()));
    assert_eq!(sorted(last.output), sorted(expected));
    for plugin in &removed {
        assert!(last.db.get(&plugin.file.path).is_none());
    }
    assert_eq!(last.db.len(), 4 * n_formats);
    for plugin in changed.iter().chain(&own) {
        let (before, after) = (
            again.db.get(&plugin.file.path).unwrap(),
            last.db.get(&plugin.file.path).unwrap(),
        );
        assert_ne!(before.attempt, after.attempt, "{:?}", plugin.file.path);
        assert!(matches!(after.status, Status::Listed(_)));
    }
    // The mended file lists the test plugin now, so the fault plugin's id has one copy left.
    for plugin in &changed {
        let id = &contents(again.db.get(&plugin.file.path).unwrap()).plugins[0].id;
        assert_eq!(last.db.copies(id).count(), 1);
        assert_ne!(
            contents(last.db.get(&plugin.file.path).unwrap()).plugins[0].id,
            *id
        );
    }
    // What nobody touched is the record it was.
    for plugin in files.app.iter().chain(&files.system) {
        let untouched = stem(&plugin.file.path) != "z-good"
            && stem(&plugin.file.path) != "own"
            && stem(&plugin.file.path) != "gone";
        if untouched {
            assert_eq!(
                last.db.get(&plugin.file.path),
                again.db.get(&plugin.file.path)
            );
        }
    }
    assert_eq!(load(&app.cache).unwrap(), last.db);
    assert!(fx.extensions().is_empty());
}
