use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use walkdir::{DirEntry, WalkDir};

use tutti_plugin_db::{
    Format, IoKind, PluginFile, SearchFolder, SearchResult, Skipped, SkippedKind,
};

use super::file::{PluginFileError, has_binding, io_kind, read_plugin_file};
use crate::Folder;

/// Every plugin file under `folders`: the one walk of the file system.
///
/// Each folder is searched for the formats it names, in the order given, and its folders in the
/// order of their names' bytes. Nothing the search meets is dropped silently: what it could not use
/// is in [`SearchResult::skipped`] and the folders it walked are in [`SearchResult::folders`] (a
/// folder that does not exist is searched, and skipped as missing).
///
/// The rules are this crate's reading of the formats, which say little about how to search:
///
/// - Links are followed, and a link to a folder that is one of the folders being walked (a loop)
///   ends the walk there. A link whose target is missing is skipped as dangling. Hidden folders are
///   entered. A Windows `.lnk` shortcut is a plain file and is not followed.
/// - A folder deeper than the folder's `max_depth` is skipped as too deep and not entered.
/// - **CLAP**: a name ending in `.clap` is a plugin file when it is a file (Linux and Windows) or a
///   bundle folder (macOS), and is not entered when it is a bundle. A `.clap` folder elsewhere is a
///   vendor folder and is entered like any other, and a `.clap` file on macOS is not a module.
/// - **VST 3**: a `.vst3` folder that holds a module for this OS and architecture is a plugin file
///   and is not entered. One that holds none is skipped as having no module for this architecture
///   and entered, since it may be a vendor folder. On Windows a `.vst3` file is a plugin file too
///   (the format's old single-file form).
/// - A name's extension is compared exactly on Linux and macOS (`.clap`, not `.CLAP`; `.vst3`, not
///   `.VST3`), as the VST 3 SDK's hosts do there, even on a case-insensitive file system: a name
///   that differs in case is an ordinary file or folder. On Windows it is compared ignoring ASCII
///   case, because Windows file names are case-insensitive (`Foo.VST3` and `Foo.vst3` name the same
///   file there), so `Foo.VST3` is a bundle (a folder) or a plugin file; this is the OS's reading,
///   not a claim about the SDK host's comparison. A folder with the extension is a bundle under
///   that rule and is never entered as a plain folder while it holds a module, so a module inside a
///   bundle is never listed on its own.
/// - A folder given twice (same path, formats, rank and depth) is searched once.
/// - A path that is not text is skipped as such: it can never be a record.
/// - A plugin reached by several routes (two folders, a link) is one file. It is found under the
///   best-ranked route, the smallest `(group, index)` of the folders, whose path is the file's
///   `load_path` and whose extension decides its format; of equal rank the first route walked wins.
///
/// A file's [`path`](PluginFile::path) is canonical, its [`load_path`](PluginFile::load_path) is
/// the route the walk took, which is what a loader opens. The fingerprint is read here, before any
/// attempt at the file.
///
/// The walk is [`walkdir`]'s: names in byte order, links followed, a folder met by two routes is
/// walked on each (the plugin file is still one, by the rule above).
///
/// This reads the file system and blocks as long as the OS takes: a dead network mount blocks it
/// and std has no timeout for that, so the caller runs it on a thread of its own, never a UI
/// thread.
///
/// `cancelled` is asked before each entry. When it says true the search stops with `None`: a part
/// of a search is no [`SearchResult`], since comparing it with a database would remove the records
/// of what was not reached.
#[must_use]
pub(crate) fn find_plugin_files(
    folders: &[Folder],
    cancelled: &mut dyn FnMut() -> bool,
) -> Option<SearchResult> {
    let mut search = Search::default();
    for folder in folders {
        search.folder(folder, cancelled)?;
    }
    Some(search.result)
}

/// What a search has so far.
#[derive(Default)]
struct Search {
    result: SearchResult,
    /// The place in `result.files` of each canonical path.
    index_of: BTreeMap<PathBuf, usize>,
    /// The folders searched, with their paths made absolute: a folder given twice is searched once.
    walked: Vec<Folder>,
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

impl Search {
    fn skip(&mut self, path: &Path, kind: SkippedKind) {
        self.result.skipped.push(Skipped {
            path: path.to_path_buf(),
            kind,
        });
    }

    /// Keeps a file unless a better-ranked route to it was found before.
    fn add(&mut self, file: PluginFile) {
        let rank = |file: &PluginFile| (file.folder.group, file.folder.index);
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

    /// Walks `folder`: links followed, folders in the order of their names' bytes. The folder is at
    /// depth 0, so the folders at `max_depth + 1` are the ones the limit leaves unentered.
    ///
    /// `None` when `cancelled` said true, before the folder was walked to its end.
    fn folder(&mut self, folder: &Folder, cancelled: &mut dyn FnMut() -> bool) -> Option<()> {
        let base = std::path::absolute(&folder.path).unwrap_or_else(|_| folder.path.clone());
        let absolute = Folder {
            path: base.clone(),
            ..folder.clone()
        };
        if self.walked.contains(&absolute) {
            return Some(());
        }
        self.walked.push(absolute);
        if !self.result.folders.contains(&base) {
            self.result.folders.push(base.clone());
        }
        let limit = folder.max_depth.saturating_add(1);
        let mut walk = WalkDir::new(&base)
            .max_depth(limit)
            .follow_links(true)
            .sort_by_file_name()
            .into_iter();
        while let Some(item) = walk.next() {
            if cancelled() {
                return None;
            }
            let entry = match item {
                Ok(entry) => entry,
                Err(error) => {
                    self.error(&error, &base);
                    continue;
                }
            };
            if entry.depth() == 0 {
                if !entry.file_type().is_dir() {
                    self.skip(&base, SkippedKind::Unreadable(IoKind::Other));
                }
                continue;
            }
            let is_dir = entry.file_type().is_dir();
            let enter = match classify(folder, &entry) {
                EntryKind::Plugin(format) => {
                    self.plugin(folder, &base, entry.path(), format);
                    false
                }
                EntryKind::Bundle => self.plugin(folder, &base, entry.path(), Format::Vst3),
                EntryKind::Folder => true,
                EntryKind::Other => false,
            };
            if enter && entry.depth() == limit {
                self.skip(entry.path(), SkippedKind::TooDeep);
            } else if is_dir && !enter && entry.depth() < limit {
                walk.skip_current_dir();
            }
        }
        Some(())
    }

    /// Records what a walk could not read. A loop is not an error: the link is not entered again.
    fn error(&mut self, error: &walkdir::Error, base: &Path) {
        let Some(io_error) = error.io_error() else {
            return;
        };
        let path = error.path().unwrap_or(base);
        let kind = match io_error.kind() {
            io::ErrorKind::NotFound if error.depth() == 0 => SkippedKind::FolderMissing,
            io::ErrorKind::NotFound => SkippedKind::Dangling,
            other => SkippedKind::Unreadable(io_kind(other)),
        };
        self.skip(path, kind);
    }

    /// Adds the plugin file at `path`, or records why it is not one. True when `path` is a bundle
    /// with no module for this architecture, which is then entered as a folder.
    fn plugin(&mut self, folder: &Folder, base: &Path, path: &Path, format: Format) -> bool {
        // The walk's `base` is the folder's path made absolute.
        let search_folder = SearchFolder {
            path: base.to_path_buf(),
            ..SearchFolder::from(folder)
        };
        match read_plugin_file(path, format, search_folder) {
            Ok(file) => {
                self.add(file);
                false
            }
            Err(error) => {
                self.skip(path, error.skipped_kind());
                matches!(error, PluginFileError::NoModuleForArch)
            }
        }
    }
}

/// What `entry` is for `folder`'s formats; a link is read as what it names.
fn classify(folder: &Folder, entry: &DirEntry) -> EntryKind {
    let (is_dir, is_file) = (entry.file_type().is_dir(), entry.file_type().is_file());
    let format = Format::from_path(entry.path())
        .filter(|format| has_binding(*format) && folder.formats.contains(format));
    match format {
        // CLAP's bundle is a folder on macOS and its library a file elsewhere.
        Some(Format::Clap) => match (cfg!(target_os = "macos"), is_dir, is_file) {
            (true, true, _) | (false, _, true) => EntryKind::Plugin(Format::Clap),
            (false, true, _) => EntryKind::Folder,
            _ => EntryKind::Other,
        },
        Some(Format::Vst3) => match (is_dir, is_file) {
            (true, _) => EntryKind::Bundle,
            (_, true) if cfg!(windows) => EntryKind::Plugin(Format::Vst3),
            _ => EntryKind::Other,
        },
        _ if is_dir => EntryKind::Folder,
        _ => EntryKind::Other,
    }
}
