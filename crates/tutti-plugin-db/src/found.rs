use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::{Change, Database, FileRecord, IoKind, PluginFile};

/// One search: the files it found, the paths it could not read, the roots it searched.
///
/// Plain data: a test builds one from values and needs no file system. The search itself is a scanner's;
/// [`Database::diff`] compares its result with the rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// Every plugin file the search found, each path once.
    pub files: Vec<PluginFile>,
    /// What the search could not use, never silently dropped.
    pub skipped: Vec<Skipped>,
    /// The roots the search walked, as the `root` of a [`FoundAt`](crate::FoundAt) it would have produced. Both sides
    /// are walk-side paths, compared by equality.
    pub searched: Vec<PathBuf>,
}

/// A path a search did not turn into a plugin file, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    /// The path as the search met it: the walked route, not a canonical path. Below a symlinked root it differs from
    /// the canonical path of the files under it; [`Database::diff`] compares it with a row's `load_path` as well as
    /// its `path`.
    pub path: PathBuf,
    /// Why it was skipped.
    pub kind: SkippedKind,
}

/// Why a search skipped a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SkippedKind {
    /// A root that does not exist (an unmounted share, say).
    RootMissing,
    /// A directory or file that could not be read.
    Unreadable(IoKind),
    /// A link whose target is missing.
    Dangling,
    /// A name that is not UTF-8, so it can never be a row.
    NotUtf8,
    /// A directory below the depth limit.
    TooDeep,
    /// A bundle with no module for this OS and architecture.
    NoModuleForArch,
}

impl SkippedKind {
    /// Whether the files under the path were left unseen, so a row below it may still exist.
    fn hides_what_is_below(self) -> bool {
        matches!(
            self,
            SkippedKind::RootMissing | SkippedKind::Unreadable(_) | SkippedKind::TooDeep
        )
    }
}

/// One path's relation between a search and the database, in [`Database::diff`]'s answer. Facts, no policy: what to
/// probe because of them is a scanner's.
///
/// An entry owns its files and rows, so it borrows nothing from the database and an app may apply changes while
/// it walks the entries.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Entry {
    /// No row has this path.
    New(PluginFile),
    /// A row has this path, and the file's fingerprint does not [match](crate::Fingerprint::matches) the row's, or
    /// its format differs.
    Changed {
        /// The file as found.
        file: PluginFile,
        /// The row it has.
        row: FileRecord,
    },
    /// The fingerprint matches, and `found` and `load_path` are the row's. The row may be listed, failed or suspected.
    Unchanged {
        /// The file as found.
        file: PluginFile,
        /// The row it has.
        row: FileRecord,
    },
    /// The fingerprint matches, and `found` or `load_path` differ.
    Moved {
        /// The file as found.
        file: PluginFile,
        /// The row it has.
        row: FileRecord,
    },
    /// The file is gone: not found, its root was searched, and no skipped path of the search is a prefix of its path.
    Removed(FileRecord),
    /// Not found, and its root was not searched.
    Unsearched(FileRecord),
    /// Not found, and a path the search could not read (or met past its depth limit, or whose root is missing) is a
    /// prefix of its path.
    UnderSkipped(FileRecord),
}

impl Entry {
    /// The row key: the file's canonical path.
    pub fn path(&self) -> &Path {
        match self {
            Entry::New(file)
            | Entry::Changed { file, .. }
            | Entry::Unchanged { file, .. }
            | Entry::Moved { file, .. } => &file.path,
            Entry::Removed(row) | Entry::Unsearched(row) | Entry::UnderSkipped(row) => {
                &row.file.path
            }
        }
    }

    /// What needs no probe: a `Moved` entry is a `Put` of its row with the file's `found` and `load_path`, a
    /// `Removed` one a `Remove` of its path. `None` for the rest.
    pub fn change(&self) -> Option<Change> {
        match self {
            Entry::Moved { file, row } => {
                let mut row = row.clone();
                row.file.found = file.found.clone();
                row.file.load_path = file.load_path.clone();
                Some(Change::Put(row))
            }
            Entry::Removed(row) => Some(Change::Remove(row.file.path.clone())),
            _ => None,
        }
    }
}

impl Database {
    /// Compares what a search found with the rows, one entry per path, in path order.
    ///
    /// A pure function of the database and `found`: it reads no file and applies no policy. `found` is taken by
    /// value so its files move into the entries; read what else you need from it first. A path found twice keeps the
    /// later file. A row that was not found is [`Removed`](Entry::Removed) only when its root was searched and no
    /// skipped path is a path-prefix of its `path` or of its `load_path` (a skipped path is the walked route, not a
    /// canonical path, so it is also compared with the route the search walked to the file); a root nobody searched, or a directory the search could not read, never purges failure history.
    ///
    /// ```
    /// # use std::collections::BTreeMap;
    /// # use std::path::PathBuf;
    /// # use tutti_plugin_db::{FileStamp, Fingerprint, Format, FoundAt, PluginFile, Timestamp};
    /// use tutti_plugin_db::{Database, Entry, Found};
    ///
    /// # let path = PathBuf::from(if cfg!(windows) { r"C:\clap\a.clap" } else { "/clap/a.clap" });
    /// # let file = PluginFile {
    /// #     load_path: path.clone(),
    /// #     format: Format::Clap,
    /// #     found: FoundAt { group: 1, index: 1, root: path.parent().unwrap().to_owned() },
    /// #     fingerprint: Fingerprint {
    /// #         scheme: 1,
    /// #         module: FileStamp { size: 8, modified: Some(Timestamp { secs: 1, nanos: 0 }), changed: None, identity: None },
    /// #         companions: BTreeMap::new(),
    /// #     },
    /// #     path,
    /// # };
    /// // A search that found one file, over a database that has never seen it: the file is new.
    /// let found = Found { files: vec![file], ..Found::default() };
    /// let entries = Database::new().diff(found);
    /// assert!(matches!(entries.as_slice(), [Entry::New(_)]));
    /// // A new file needs a probe, not a change: there is nothing to apply yet.
    /// assert!(entries[0].change().is_none());
    /// ```
    pub fn diff(&self, found: Found) -> Vec<Entry> {
        let Found {
            files,
            skipped,
            searched,
        } = found;
        let mut files: BTreeMap<PathBuf, PluginFile> = files
            .into_iter()
            .map(|file| (file.path.clone(), file))
            .collect();
        let mut entries: Vec<Entry> = self
            .files()
            .map(|row| match files.remove(&row.file.path) {
                Some(file) => compare(file, row.clone()),
                None => missing(row.clone(), &searched, &skipped),
            })
            .collect();
        entries.extend(files.into_values().map(Entry::New));
        entries.sort_by(|a, b| a.path().cmp(b.path()));
        entries
    }
}

fn compare(file: PluginFile, row: FileRecord) -> Entry {
    if file.format != row.file.format || !file.fingerprint.matches(&row.file.fingerprint) {
        Entry::Changed { file, row }
    } else if file.found != row.file.found || file.load_path != row.file.load_path {
        Entry::Moved { file, row }
    } else {
        Entry::Unchanged { file, row }
    }
}

fn missing(row: FileRecord, searched: &[PathBuf], skipped: &[Skipped]) -> Entry {
    if !searched.contains(&row.file.found.root) {
        Entry::Unsearched(row)
    } else if skipped.iter().any(|s| {
        // The row's canonical path and the route the search walked to the skipped entry differ below a
        // symlinked root, so the row is compared by its canonical path and by its `load_path`, the route the
        // search walked to the file.
        s.kind.hides_what_is_below()
            && (row.file.load_path.starts_with(&s.path) || row.file.path.starts_with(&s.path))
    }) {
        Entry::UnderSkipped(row)
    } else {
        Entry::Removed(row)
    }
}
