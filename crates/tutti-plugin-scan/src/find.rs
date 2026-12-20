use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, DirEntry};
use std::io;
use std::path::{Path, PathBuf};

use tutti_plugin_db::{Format, PluginFile, SearchResult, SearchRoot, Skipped, SkippedKind};

use crate::Root;
use crate::file::{PluginFileError, has_binding, io_kind, read_plugin_file};

/// Every plugin file under `roots`: the one walk of the file system.
///
/// Each root is searched for the formats it names, in the order given, and its folders in the order of their names'
/// bytes. Nothing the search meets is dropped silently: what it could not use is in [`SearchResult::skipped`] and the roots
/// it walked are in [`SearchResult::roots`] (a root that does not exist is searched, and skipped as missing).
///
/// The rules are this crate's reading of the formats, which say little about how to search:
///
/// - Links are followed, and a folder is entered once by its canonical path, so a link that loops ends the walk
///   there. A link whose target is missing is skipped as dangling. Hidden folders are entered. A Windows `.lnk`
///   shortcut is a plain file and is not followed.
/// - A folder deeper than the root's `max_depth` is skipped as too deep and not entered.
/// - **CLAP**: a name ending in `.clap` is a plugin file when it is a file (Linux and Windows) or a bundle folder
///   (macOS), and is not entered when it is a bundle. A `.clap` folder elsewhere is a vendor folder and is entered
///   like any other, and a `.clap` file on macOS is not a module.
/// - **VST 3**: a `.vst3` folder that holds a module for this OS and architecture is a plugin file and is not
///   entered. One that holds none is skipped as having no module for this architecture and entered, since it may
///   be a vendor folder. On Windows a `.vst3` file is a plugin file too (the format's old single-file form).
/// - A name's extension is compared exactly on Linux and macOS (`.clap`, not `.CLAP`; `.vst3`, not `.VST3`), as the
///   VST 3 SDK's hosts do there, even on a case-insensitive file system: a name that differs in case is an
///   ordinary file or folder. On Windows it is compared ignoring ASCII case, because Windows file names are
///   case-insensitive (`Foo.VST3` and `Foo.vst3` name the same file there), so `Foo.VST3` is a bundle (a folder)
///   or a plugin file; this is the OS's reading, not a claim about the SDK host's comparison. A
///   folder with the extension is a bundle under that rule and is never entered as a plain folder while it holds a
///   module, so a module inside a bundle is never listed on its own.
/// - A root given twice (same path, formats, rank and depth) is searched once.
/// - A path that is not text is skipped as such: it can never be a row.
/// - A plugin reached by several routes (two roots, a link) is one file. It is found under the best-ranked route,
///   the smallest `(group, index)` of the roots, whose path is the file's `load_path` and whose extension decides its
///   format; of equal rank the first route walked wins.
///
/// A file's [`path`](PluginFile::path) is canonical, its [`load_path`](PluginFile::load_path) is the route the walk
/// took, which is what a loader opens. The fingerprint is read here, before any attempt at the file.
///
/// This reads the file system and blocks as long as the OS takes: a dead network mount blocks it and std has no
/// timeout for that, so the caller runs it on a thread of its own, never a UI thread.
///
/// ```
/// use tutti_plugin_db::SkippedKind;
/// use tutti_plugin_scan::{Root, find_plugin_files};
///
/// # fn main() -> std::io::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let unmounted = Root { path: folder.path().join("unmounted"), ..Root::default() };
/// let found = find_plugin_files(&[unmounted]);
/// assert!(found.files.is_empty());
/// assert_eq!(found.skipped[0].kind, SkippedKind::RootMissing);
/// # Ok(())
/// # }
/// ```
#[must_use]
pub fn find_plugin_files(roots: &[Root]) -> SearchResult {
    let mut search = Search::default();
    for root in roots {
        search.root(root);
    }
    search.result
}

/// What a search has so far.
#[derive(Default)]
struct Search {
    result: SearchResult,
    /// The place in `result.files` of each canonical path.
    index_of: BTreeMap<PathBuf, usize>,
    /// The roots searched, with their paths made absolute: a root given twice is searched once.
    walked: Vec<Root>,
}

impl Search {
    fn skip(&mut self, path: &Path, kind: SkippedKind) {
        self.result.skipped.push(Skipped {
            path: path.to_path_buf(),
            kind,
        });
    }

    /// Keeps a file unless a better-ranked route to it was found before.
    fn add(&mut self, file: PluginFile) {
        let rank = |file: &PluginFile| (file.root.group, file.root.index);
        match self.index_of.get(&file.path) {
            Some(&place) if rank(&file) < rank(&self.result.files[place]) => {
                self.result.files[place] = file;
            }
            Some(_) => {}
            None => {
                self.index_of
                    .insert(file.path.clone(), self.result.files.len());
                self.result.files.push(file);
            }
        }
    }

    fn root(&mut self, root: &Root) {
        let base = std::path::absolute(&root.path).unwrap_or_else(|_| root.path.clone());
        let absolute = Root {
            path: base.clone(),
            ..root.clone()
        };
        if self.walked.contains(&absolute) {
            return;
        }
        self.walked.push(absolute);
        if !self.result.roots.contains(&base) {
            self.result.roots.push(base.clone());
        }
        let mut walk = Walk {
            root,
            base: &base,
            entered: HashSet::new(),
        };
        walk.dir(self, &base, 0);
    }
}

/// The walk of one root.
struct Walk<'a> {
    root: &'a Root,
    base: &'a Path,
    /// The canonical paths of the folders entered: a folder is entered once.
    entered: HashSet<PathBuf>,
}

/// What a name found in a folder is.
enum EntryKind {
    /// A plugin file of the format, which is not entered.
    Plugin(Format),
    /// A folder to enter.
    Folder,
    /// A `.vst3` folder: a plugin file if it holds a module, else a folder to enter.
    Bundle,
    /// Neither.
    Other,
}

impl Walk<'_> {
    fn dir(&mut self, search: &mut Search, dir: &Path, depth: usize) {
        let opened = fs::canonicalize(dir).and_then(|canonical| Ok((canonical, entries(dir)?)));
        let (canonical, (entries, unread)) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                let missing = depth == 0 && error.kind() == io::ErrorKind::NotFound;
                let kind = if missing {
                    SkippedKind::RootMissing
                } else {
                    SkippedKind::Unreadable(io_kind(error.kind()))
                };
                search.skip(dir, kind);
                return;
            }
        };
        if !self.entered.insert(canonical) {
            return;
        }
        // An entry the OS failed to read has no name to skip by: the folder is recorded, and the entries read are
        // searched.
        if let Some(error) = unread {
            search.skip(dir, SkippedKind::Unreadable(io_kind(error.kind())));
        }
        for entry in entries {
            self.entry(search, &entry, depth);
        }
    }

    fn entry(&mut self, search: &mut Search, entry: &DirEntry, depth: usize) {
        let path = entry.path();
        let (is_dir, is_file) = match file_kind(entry, &path) {
            Ok(kind) => kind,
            Err(error) => {
                let kind = match error.kind() {
                    io::ErrorKind::NotFound => SkippedKind::Dangling,
                    other => SkippedKind::Unreadable(io_kind(other)),
                };
                search.skip(&path, kind);
                return;
            }
        };
        match self.classify(path.extension(), is_dir, is_file) {
            EntryKind::Plugin(format) => {
                self.plugin(search, &path, format);
            }
            EntryKind::Bundle => {
                if self.plugin(search, &path, Format::Vst3) {
                    self.folder(search, &path, depth);
                }
            }
            EntryKind::Folder => self.folder(search, &path, depth),
            EntryKind::Other => {}
        }
    }

    fn classify(&self, extension: Option<&OsStr>, is_dir: bool, is_file: bool) -> EntryKind {
        let named = |format: Format, text: &str| {
            has_binding(format)
                && self.root.formats.contains(&format)
                && has_extension(extension, text)
        };
        if named(Format::Clap, "clap") {
            // CLAP's bundle is a folder on macOS and its library a file elsewhere.
            return match (cfg!(target_os = "macos"), is_dir, is_file) {
                (true, true, _) | (false, _, true) => EntryKind::Plugin(Format::Clap),
                (false, true, _) => EntryKind::Folder,
                _ => EntryKind::Other,
            };
        }
        if named(Format::Vst3, "vst3") {
            return match (is_dir, is_file) {
                (true, _) => EntryKind::Bundle,
                (_, true) if cfg!(windows) => EntryKind::Plugin(Format::Vst3),
                _ => EntryKind::Other,
            };
        }
        if is_dir {
            EntryKind::Folder
        } else {
            EntryKind::Other
        }
    }

    /// Adds the plugin file at `path`, or records why it is not one. True when `path` is a bundle with no module for
    /// this architecture, which is then entered as a folder.
    fn plugin(&mut self, search: &mut Search, path: &Path, format: Format) -> bool {
        let root = SearchRoot {
            path: self.base.to_path_buf(),
            group: self.root.group,
            index: self.root.index,
        };
        match read_plugin_file(path, format, root) {
            Ok(file) => {
                search.add(file);
                false
            }
            Err(error) => {
                search.skip(path, error.skipped_kind());
                matches!(error, PluginFileError::NoModuleForArch)
            }
        }
    }

    fn folder(&mut self, search: &mut Search, path: &Path, depth: usize) {
        if depth >= self.root.max_depth {
            search.skip(path, SkippedKind::TooDeep);
        } else {
            self.dir(search, path, depth + 1);
        }
    }
}

/// Whether `extension` is `text` (without the dot): exactly on Linux and macOS, as the VST 3 SDK's hosts compare it
/// there; ignoring ASCII case on Windows, whose file names are case-insensitive.
fn has_extension(extension: Option<&OsStr>, text: &str) -> bool {
    match extension {
        Some(extension) if cfg!(windows) => extension
            .to_str()
            .is_some_and(|extension| extension.eq_ignore_ascii_case(text)),
        Some(extension) => extension == OsStr::new(text),
        None => false,
    }
}

/// The entries of a folder in the order of their names' bytes, and the first error of an entry that could not be read.
fn entries(dir: &Path) -> io::Result<(Vec<DirEntry>, Option<io::Error>)> {
    let mut entries = Vec::new();
    let mut unread = None;
    for entry in fs::read_dir(dir)? {
        match entry {
            Ok(entry) => entries.push(entry),
            Err(error) => {
                unread.get_or_insert(error);
            }
        }
    }
    entries.sort_by_key(DirEntry::file_name);
    Ok((entries, unread))
}

/// Whether an entry is a folder or a file, following a link to what it names.
fn file_kind(entry: &DirEntry, path: &Path) -> io::Result<(bool, bool)> {
    let file_type = entry.file_type()?;
    let file_type = if file_type.is_symlink() {
        fs::metadata(path)?.file_type()
    } else {
        file_type
    };
    Ok((file_type.is_dir(), file_type.is_file()))
}
