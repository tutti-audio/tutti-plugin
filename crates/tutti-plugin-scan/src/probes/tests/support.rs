//! Fixtures and drivers the tests share.

use std::fs::{self, File};
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::PathBuf;
use std::time::Duration;

use std::collections::BTreeMap;
use tempfile::TempDir;

use tutti_plugin_db::{
    AttemptId, Database, FileRecord, FileStamp, Fingerprint, Format, PluginFile, SearchFolder,
    Timestamp,
};

use crate::rules::Reason;
use crate::test_support::read_at;
use crate::{Attempt, Finished, Limits, Outcome, Prober, ScanJob, SentinelDir, Verdict};

#[path = "../../../tests/common/tree.rs"]
mod tree;

pub(crate) use tree::{HANG_GUARD, formats, until};

/// A temporary folder with a sentinel directory in it and a prober over it.
pub(crate) struct Fixture {
    pub(crate) folder: TempDir,
    pub(crate) dir: SentinelDir,
    pub(crate) prober: Prober,
}

pub(crate) fn fixture() -> Fixture {
    let folder = tempfile::tempdir().unwrap();
    let dir = SentinelDir::open(folder.path().join("sentinel")).unwrap();
    let mut prober = Prober::new(child(), dir.clone());
    // A probe of a plugin that loads takes however long a loaded machine takes: the limit is for a hang.
    prober.limits = Limits {
        timeout: HANG_GUARD,
        alone_factor: NonZeroU32::new(1).unwrap(),
        kill_timeout: Duration::from_secs(30),
        ..Limits::default()
    };
    Fixture {
        folder,
        dir,
        prober,
    }
}

impl Fixture {
    /// The prober with a limit short enough for a plugin that hangs to meet it, and as much room alone as the
    /// factor gives.
    pub(crate) fn limited(&mut self, timeout: Duration, alone_factor: u32) {
        self.prober.limits.timeout = timeout;
        self.prober.limits.alone_factor = NonZeroU32::new(alone_factor).unwrap();
    }

    pub(crate) fn parallel(&mut self, parallel: usize) {
        self.prober.parallel = NonZeroUsize::new(parallel).unwrap();
    }

    /// A path in the test's folder.
    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// The extensions of the sentinel directory's files, sorted.
    pub(crate) fn extensions(&self) -> Vec<String> {
        let mut found: Vec<String> = fs::read_dir(self.dir.path())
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

    /// The attempts that have a file of this extension in the sentinel directory.
    pub(crate) fn attempts_with(&self, extension: &str) -> Vec<AttemptId> {
        attempts_with(&self.dir, extension)
    }

    /// Whether the lock of `id` is free: nobody holds it, or it is gone.
    pub(crate) fn lock_is_free(&self, id: AttemptId) -> bool {
        !is_locked(&self.dir, id)
    }
}

/// The attempts that have a file of this extension in the sentinel directory.
pub(crate) fn attempts_with(dir: &SentinelDir, extension: &str) -> Vec<AttemptId> {
    let mut found: Vec<AttemptId> = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            let (id, ext) = name.split_once('.')?;
            (ext == extension).then(|| id.parse().unwrap())
        })
        .collect();
    found.sort();
    found
}

/// The attempts whose input is in the sentinel directory, read back.
pub(crate) fn attempts(dir: &SentinelDir) -> Vec<Attempt> {
    attempts_with(dir, "input")
        .into_iter()
        .filter_map(|id| dir.read_attempt(id).ok())
        .collect()
}

/// Whether some process holds the lock of `id`.
pub(crate) fn is_locked(dir: &SentinelDir, id: AttemptId) -> bool {
    match File::options()
        .read(true)
        .write(true)
        .open(dir.path().join(format!("{id}.lock")))
    {
        Ok(lock) => lock.try_lock().is_err(),
        Err(_) => false,
    }
}

/// The limit a probe of a fault plugin in `mode` gets: a mode that hangs meets a short one, and every mode that
/// completes gets the hang guard, so a slow machine never turns one into a timeout.
///
/// A mode that hangs after its plugin is loaded (`hang-in-…`) is judged by what was listed before, so its limit has
/// to leave a busy machine the time to load a plugin it has never opened.
pub(crate) fn limit_for(mode: &str) -> Duration {
    if mode.starts_with("hang-in-") {
        Duration::from_secs(20)
    } else if mode == "hang" {
        Duration::from_secs(5)
    } else {
        HANG_GUARD
    }
}

/// The scanner's child: the package's binary, which cargo builds with the integration tests.
pub(crate) fn child() -> PathBuf {
    tree::above_the_test(&format!(
        "tutti-plugin-scan{}",
        std::env::consts::EXE_SUFFIX
    ))
}

/// A plugin of a tree, and the file a scan reads of it.
#[derive(Clone, Debug)]
pub(crate) struct Plugin {
    pub(crate) file: PluginFile,
    plugin: tree::Plugin,
}

impl std::ops::Deref for Plugin {
    type Target = tree::Plugin;

    fn deref(&self) -> &tree::Plugin {
        &self.plugin
    }
}

impl Plugin {
    fn new(plugin: tree::Plugin) -> Plugin {
        let file = read_at(&plugin.path, plugin.format).unwrap();
        Plugin { file, plugin }
    }

    /// The plugin as a file to open, to run among others.
    pub(crate) fn item(&self) -> ScanJob {
        self.item_in(false)
    }

    pub(crate) fn item_in(&self, alone: bool) -> ScanJob {
        ScanJob {
            file: self.file.clone(),
            reason: Reason::New,
            previous: None,
            alone,
        }
    }
}

/// Fault plugins and the format bindings' test plugins, copied into a folder of the test's own.
pub(crate) struct Tree(tree::Tree);

impl Tree {
    pub(crate) fn new(folder: impl Into<PathBuf>) -> Tree {
        Tree(tree::Tree::new(folder))
    }

    pub(crate) fn fault(&self, format: Format, name: &str, mode: &str) -> Plugin {
        Plugin::new(self.0.fault(format, name, mode))
    }

    pub(crate) fn test_plugin(&self, format: Format, name: &str) -> Plugin {
        Plugin::new(self.0.test_plugin(format, name))
    }
}

/// A plugin file that is not on disk: what a probe that opens nothing is given.
pub(crate) fn fake(name: &str) -> PluginFile {
    let path = if cfg!(windows) {
        PathBuf::from(format!("C:\\fake\\{name}.clap"))
    } else {
        PathBuf::from(format!("/fake/{name}.clap"))
    };
    PluginFile {
        load_path: path.clone(),
        format: Format::Clap,
        folder: SearchFolder {
            path: path.parent().unwrap().to_owned(),
            group: 1,
            index: 1,
        },
        fingerprint: Fingerprint {
            scheme: 1,
            module: FileStamp {
                size: 4096,
                modified: Some(Timestamp {
                    secs: 1_000,
                    nanos: 0,
                }),
                changed: Some(Timestamp {
                    secs: 2_000,
                    nanos: 0,
                }),
                identity: Some(77),
            },
            companions: BTreeMap::new(),
        },
        path,
    }
}

/// A file to probe that is not on disk.
pub(crate) fn fake_item(name: &str) -> ScanJob {
    ScanJob {
        file: fake(name),
        reason: Reason::New,
        previous: None,
        alone: false,
    }
}

/// Opens one file and waits for its child, confirming nothing: the first result of a [`Probes`] over it.
pub(crate) fn probe_one(prober: &Prober, item: ScanJob) -> Finished {
    prober.probe_all([item]).next().expect("one file")
}

/// What a result folded into the database: the record, and whether it asked for a confirming probe.
pub(crate) fn recorded(outcome: &Outcome) -> (&FileRecord, bool) {
    match &outcome.result {
        Ok(Verdict {
            record,
            retry_alone,
        }) => (record, *retry_alone),
        other => panic!("no record was recorded: {other:?}"),
    }
}

/// Runs the `Probes` to its end, applying each result to the database and committing it, as an app does.
pub(crate) fn run_all(prober: &Prober, items: Vec<ScanJob>) -> (Database, Vec<Outcome>) {
    let mut database = Database::new();
    let observations = run_all_into(&mut database, prober.probe_all(items));
    (database, observations)
}

/// Applies and commits what `probes` yields.
pub(crate) fn run_all_into(
    database: &mut Database,
    probes: impl Iterator<Item = Finished>,
) -> Vec<Outcome> {
    probes.map(|output| commit(database, output)).collect()
}

/// Applies one result to the database and commits it.
pub(crate) fn commit(database: &mut Database, output: Finished) -> Outcome {
    let outcome = output.pending.outcome().clone();
    if let Ok(verdict) = &outcome.result {
        database.insert(verdict.record.clone()).unwrap();
    }
    output.pending.commit().unwrap();
    outcome
}
