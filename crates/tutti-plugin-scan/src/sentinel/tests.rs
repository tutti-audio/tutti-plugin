//! The crash sentinel over files in a temporary directory: a child that died is a `Sentinel` that was dropped, the
//! way it was left; the parent's recovery is `recover`.

mod claim;
mod dir;
mod holder;
mod pending;
mod recover;

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use crate::sentinel::Recovered;
use crate::{Attempt, DescribeError, Pending, Policy, Sentinel, SentinelDir, Task, recover};
use tempfile::TempDir;
use tutti_plugin_db::{Contents, Database, PluginFile};

use crate::test_support::ts;

pub(crate) const LIMIT: Duration = Duration::from_secs(15);

/// A sentinel directory in a temporary folder that goes with the value.
pub(crate) struct Fixture {
    pub(crate) dir: SentinelDir,
    pub(crate) path: PathBuf,
    _folder: TempDir,
}

pub(crate) fn fixture() -> Fixture {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("sentinel");
    Fixture {
        dir: SentinelDir::open(&path).unwrap(),
        path,
        _folder: folder,
    }
}

impl Fixture {
    /// An attempt at `file` started at second `started`, locked: what the process that runs plugin code holds.
    pub(crate) fn lock_attempt(
        &self,
        file: &PluginFile,
        started: i64,
        alone: bool,
    ) -> (Attempt, Sentinel) {
        let attempt = self
            .dir
            .new_attempt(Task::Describe(file.clone()), ts(started), alone, LIMIT)
            .unwrap();
        let sentinel = self.dir.lock(&attempt).unwrap();
        (attempt, sentinel)
    }

    /// The file of an attempt.
    pub(crate) fn file(&self, attempt: &Attempt, extension: &str) -> PathBuf {
        self.path.join(format!("{}.{extension}", attempt.id))
    }

    /// The extensions of the files of the directory, sorted: what an attempt has left.
    pub(crate) fn extensions(&self) -> Vec<String> {
        extensions_in(&self.path)
    }

    /// Recovery at a time before every file in the directory, so no file is old enough to be an orphan.
    pub(crate) fn recover(&self, db: &Database) -> Recovered {
        recover(&self.dir, ts(0), db, &Policy::default())
    }
}

pub(crate) fn extensions_in(dir: &std::path::Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(dir)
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

/// The one pending result of a recovery that found nothing unreadable.
pub(crate) fn only(recovered: Recovered) -> Pending {
    assert!(
        recovered.unreadable.is_empty(),
        "{:?}",
        recovered.unreadable
    );
    let mut pending = recovered.pending;
    assert_eq!(pending.len(), 1, "{pending:?}");
    pending.pop().unwrap()
}

pub(crate) fn described() -> Result<Contents, DescribeError> {
    Ok(crate::test_support::contents())
}
