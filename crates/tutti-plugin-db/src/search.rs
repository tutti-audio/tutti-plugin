use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::{Database, FileRecord, IoKind, PluginFile};

/// What a search of the plugin folders found.
///
/// A scanner fills it, and [`diff`](Self::diff) compares it with the database.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchResult {
    /// The plugin files, each path once.
    pub files: Vec<PluginFile>,
    /// The files and folders that could not be used.
    pub skipped: Vec<Skipped>,
    /// The folders that were searched.
    pub roots: Vec<PathBuf>,
}

/// A file or folder that a search could not use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    /// Its path, as the search reached it. It may contain symbolic links.
    pub path: PathBuf,
    /// Why it was skipped.
    pub kind: SkippedKind,
}

/// Why a search skipped a file or folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SkippedKind {
    /// A folder to search does not exist. It may be on a drive that is not connected.
    RootMissing,
    /// It could not be read.
    Unreadable(IoKind),
    /// It is a symbolic link to something that does not exist. That may be on a drive that is not connected.
    Dangling,
    /// Its name is not valid UTF-8.
    NotUtf8,
    /// It is too many folders deep.
    TooDeep,
    /// It is a plugin, but not for this operating system and processor.
    NoModuleForArch,
}

impl SkippedKind {
    /// Whether a file at `path` was left unseen because `skipped` was skipped for this reason, so its row may still
    /// stand. A dangling link hides what was below it, and says that a file at the link itself is gone.
    fn hides(self, skipped: &Path, path: &Path) -> bool {
        match self {
            SkippedKind::RootMissing | SkippedKind::Unreadable(_) | SkippedKind::TooDeep => {
                path.starts_with(skipped)
            }
            SkippedKind::Dangling => path != skipped && path.starts_with(skipped),
            SkippedKind::NotUtf8 | SkippedKind::NoModuleForArch => false,
        }
    }
}

/// How a plugin file differs from what the database says about it, from [`SearchResult::diff`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DiffEntry {
    /// The file is not in the database.
    New(PluginFile),
    /// The file has changed.
    Changed {
        /// The file as found.
        file: PluginFile,
        /// The row it has.
        row: FileRecord,
    },
    /// The file has not changed. The record may be of a file that could not be opened.
    Unchanged {
        /// The file as found.
        file: PluginFile,
        /// The row it has.
        row: FileRecord,
    },
    /// The file has not changed, but was found through another folder or link.
    Moved {
        /// The file as found.
        file: PluginFile,
        /// The row it has.
        row: FileRecord,
    },
    /// The search looked where the file was, and found no usable plugin there.
    Removed(FileRecord),
    /// The file was not found, but its folder was not searched.
    NotSearched(FileRecord),
    /// The file was not found, but the search could not look where it was, for example because the drive is not
    /// connected.
    InSkippedFolder(FileRecord),
}

impl DiffEntry {
    /// Returns the path of the file.
    pub fn path(&self) -> &Path {
        match self {
            DiffEntry::New(file)
            | DiffEntry::Changed { file, .. }
            | DiffEntry::Unchanged { file, .. }
            | DiffEntry::Moved { file, .. } => &file.path,
            DiffEntry::Removed(row)
            | DiffEntry::NotSearched(row)
            | DiffEntry::InSkippedFolder(row) => &row.file.path,
        }
    }
}

impl SearchResult {
    /// Compares what the search found with the database. Returns one entry for each file, sorted by path.
    ///
    /// It reads no files. A file that was not found is [`Removed`](DiffEntry::Removed) only if the search could look
    /// where it was. If its folder was not searched, is missing, could not be read or is too deep, you get
    /// [`NotSearched`](DiffEntry::NotSearched) or [`InSkippedFolder`](DiffEntry::InSkippedFolder) instead. The same
    /// goes for a folder that is a link to something that does not exist, but not for a file that is such a link.
    ///
    /// If `files` holds a path twice, the later one counts.
    ///
    /// # Examples
    ///
    /// ```
    /// # use std::collections::BTreeMap;
    /// # use std::path::PathBuf;
    /// # use tutti_plugin_db::{FileStamp, Fingerprint, Format, SearchRoot, PluginFile, Timestamp};
    /// use tutti_plugin_db::{Database, DiffEntry, SearchResult};
    ///
    /// # let path = PathBuf::from(if cfg!(windows) { r"C:\clap\a.clap" } else { "/clap/a.clap" });
    /// # let file = PluginFile {
    /// #     load_path: path.clone(),
    /// #     format: Format::Clap,
    /// #     root: SearchRoot { path: path.parent().unwrap().to_owned(), group: 1, index: 1 },
    /// #     fingerprint: Fingerprint {
    /// #         scheme: 1,
    /// #         module: FileStamp { size: 8, modified: Some(Timestamp { secs: 1, nanos: 0 }), changed: None, identity: None },
    /// #         companions: BTreeMap::new(),
    /// #     },
    /// #     path,
    /// # };
    /// // The search found one file, and the database is empty: the file is new.
    /// let result = SearchResult { files: vec![file], ..SearchResult::default() };
    /// let entries = result.diff(&Database::new());
    /// assert!(matches!(entries.as_slice(), [DiffEntry::New(_)]));
    /// ```
    pub fn diff(self, database: &Database) -> Vec<DiffEntry> {
        let SearchResult {
            files,
            skipped,
            roots,
        } = self;
        let mut files: BTreeMap<PathBuf, PluginFile> = files
            .into_iter()
            .map(|file| (file.path.clone(), file))
            .collect();
        let mut entries: Vec<DiffEntry> = database
            .files()
            .map(|row| match files.remove(&row.file.path) {
                Some(file) => compare(file, row.clone()),
                None => missing(row.clone(), &roots, &skipped),
            })
            .collect();
        entries.extend(files.into_values().map(DiffEntry::New));
        entries.sort_by(|a, b| a.path().cmp(b.path()));
        entries
    }
}

fn compare(file: PluginFile, row: FileRecord) -> DiffEntry {
    if file.format != row.file.format || !file.fingerprint.matches(&row.file.fingerprint) {
        DiffEntry::Changed { file, row }
    } else if file.root != row.file.root || file.load_path != row.file.load_path {
        DiffEntry::Moved { file, row }
    } else {
        DiffEntry::Unchanged { file, row }
    }
}

fn missing(row: FileRecord, roots: &[PathBuf], skipped: &[Skipped]) -> DiffEntry {
    if !roots.contains(&row.file.root.path) {
        DiffEntry::NotSearched(row)
    } else if skipped.iter().any(|s| {
        // The row's canonical path and the route the search walked to the skipped entry differ below a
        // symlinked root, so the row is compared by its canonical path and by its `load_path`, the route the
        // search walked to the file.
        s.kind.hides(&s.path, &row.file.load_path) || s.kind.hides(&s.path, &row.file.path)
    }) {
        DiffEntry::InSkippedFolder(row)
    } else {
        DiffEntry::Removed(row)
    }
}
