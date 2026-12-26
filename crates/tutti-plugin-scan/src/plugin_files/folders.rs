use std::path::PathBuf;

use tutti_plugin_db::{Format, SearchFolder};

use super::file::has_binding;

/// One folder to search and where it ranks.
///
/// `group` and `index` rank the plugin files found under it against the same plugin found
/// elsewhere: smaller wins ([`Database::copies`](tutti_plugin_db::Database::copies)). A folder an
/// app builds itself ranks before every standard folder at group 0, because an explicit setting
/// beats a default. `formats` is the subset of the compiled-in formats the folder is searched for,
/// and `max_depth` how many folders below `path` the search enters (0 reads `path`'s own entries
/// only).
///
/// The default is an empty path, every compiled-in format, group 0, index 0 and a depth of 32:
/// `Folder { path, ..Folder::default() }`.
///
/// `index` is 0 for every folder the app builds with the default: two such folders tie, and the
/// files of both are ranked by their paths. An app that cares which of its folders wins numbers
/// them.
///
/// A relative `path` is made absolute against the working directory when the search starts, so the
/// paths of the files found do not depend on it afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Folder {
    /// The folder.
    pub(crate) path: PathBuf,
    /// The level it ranks at.
    pub(crate) group: u8,
    /// Its position within the level.
    pub(crate) index: u16,
    /// The formats to look for.
    pub(crate) formats: Vec<Format>,
    /// How many folders deep the search goes below `path`.
    pub(crate) max_depth: usize,
}

/// The record's record of where a file was found: the folder's place in the ranking, with the
/// folder the walk was in.
impl From<&Folder> for SearchFolder {
    fn from(folder: &Folder) -> SearchFolder {
        SearchFolder {
            path: folder.path.clone(),
            group: folder.group,
            index: folder.index,
        }
    }
}

impl Default for Folder {
    fn default() -> Self {
        Folder {
            path: PathBuf::new(),
            group: 0,
            index: 0,
            formats: compiled_formats(),
            max_depth: 32,
        }
    }
}

/// The formats this build has a binding for.
fn compiled_formats() -> Vec<Format> {
    [Format::Clap, Format::Vst3]
        .into_iter()
        .filter(|format| has_binding(*format))
        .collect()
}

/// The folders CLAP plugins live in, in the binding's order: group 1 the directories of
/// `CLAP_PATH`, group 2 the user's folder, group 3 the machine's. `index` is the folder's position
/// in the binding's list.
///
/// A group the binding does not know yet ranks last (group 255).
#[cfg(feature = "clap")]
#[must_use]
pub(crate) fn clap_folders(env: &tutti_clap::SearchEnv) -> Vec<Folder> {
    use tutti_clap::Origin;

    tutti_clap::search_paths(env)
        .into_iter()
        .map(|folder| Folder {
            path: folder.path,
            group: match folder.group {
                Origin::Env => 1,
                Origin::User => 2,
                Origin::Global => 3,
                _ => u8::MAX,
            },
            index: folder.index,
            formats: vec![Format::Clap],
            ..Folder::default()
        })
        .collect()
}

/// The folders VST 3 plugins live in, in the portal's order: group 1 the user's folder, group 2 the
/// machine's, group 3 the application's. `index` is the portal's number of the folder.
///
/// A level the binding does not know yet ranks last (group 255).
#[cfg(feature = "vst3")]
#[must_use]
pub(crate) fn vst3_folders(env: &tutti_vst3::SearchEnv) -> Vec<Folder> {
    use tutti_vst3::Level;

    tutti_vst3::search_paths(env)
        .into_iter()
        .map(|folder| Folder {
            path: folder.path,
            group: match folder.group {
                Level::User => 1,
                Level::Global => 2,
                Level::Application => 3,
                _ => u8::MAX,
            },
            index: folder.index,
            formats: vec![Format::Vst3],
            ..Folder::default()
        })
        .collect()
}

/// The standard folders of every compiled-in format, read from this process's environment: the CLAP
/// folders, then the VST 3 ones.
#[must_use]
pub(crate) fn standard_folders() -> Vec<Folder> {
    let mut folders = Vec::new();
    #[cfg(feature = "clap")]
    folders.extend(clap_folders(&tutti_clap::SearchEnv::from_process()));
    #[cfg(feature = "vst3")]
    folders.extend(vst3_folders(&tutti_vst3::SearchEnv::from_process()));
    folders
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_folder_takes_the_folders_place_and_path() {
        let folder = Folder {
            path: PathBuf::from("/plugins"),
            group: 3,
            index: 7,
            ..Folder::default()
        };
        assert_eq!(
            SearchFolder::from(&folder),
            SearchFolder {
                path: PathBuf::from("/plugins"),
                group: 3,
                index: 7,
            }
        );
    }
}
