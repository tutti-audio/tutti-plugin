use std::path::PathBuf;

use tutti_plugin_db::{Format, SearchRoot};

use crate::file::has_binding;

/// One folder to search and where it ranks.
///
/// `group` and `index` rank the plugin files found under it against the same plugin found elsewhere: smaller wins
/// ([`Database::copies`](tutti_plugin_db::Database::copies)). A root an app builds itself ranks before every standard
/// root at group 0, because an explicit setting beats a default. `formats` is the subset of the compiled-in formats
/// the folder is searched for, and `max_depth` how many folders below `path` the search enters (0 reads `path`'s own
/// entries only).
///
/// The default is an empty path, every compiled-in format, group 0, index 0 and a depth of 32:
/// `Root { path, ..Root::default() }`.
///
/// `index` is 0 for every root the app builds with the default: two such roots tie, and the files of both are ranked
/// by their paths. An app that cares which of its roots wins numbers them.
///
/// A relative `path` is made absolute against the working directory when the search starts, so the paths of the
/// files found do not depend on it afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root {
    /// The folder.
    pub path: PathBuf,
    /// The level it ranks at.
    pub group: u8,
    /// Its position within the level.
    pub index: u16,
    /// The formats to look for.
    pub formats: Vec<Format>,
    /// How many folders deep the search goes below `path`.
    pub max_depth: usize,
}

/// The row's record of where a file was found: the root's place in the ranking, with the folder the walk was in.
impl From<&Root> for SearchRoot {
    fn from(root: &Root) -> SearchRoot {
        SearchRoot {
            path: root.path.clone(),
            group: root.group,
            index: root.index,
        }
    }
}

impl Default for Root {
    fn default() -> Self {
        Root {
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

/// The folders CLAP plugins live in, in the binding's order: group 1 the directories of `CLAP_PATH`, group 2 the
/// user's folder, group 3 the machine's. `index` is the folder's position in the binding's list.
///
/// A group the binding does not know yet ranks last (group 255).
#[cfg(feature = "clap")]
#[must_use]
pub fn clap_roots(env: &tutti_clap::search::SearchEnv) -> Vec<Root> {
    use tutti_clap::search::Origin;

    tutti_clap::search::search_paths(env)
        .into_iter()
        .map(|folder| Root {
            path: folder.path,
            group: match folder.group {
                Origin::Env => 1,
                Origin::User => 2,
                Origin::Global => 3,
                _ => u8::MAX,
            },
            index: folder.index,
            formats: vec![Format::Clap],
            ..Root::default()
        })
        .collect()
}

/// The folders VST 3 plugins live in, in the portal's order: group 1 the user's folder, group 2 the machine's,
/// group 3 the application's. `index` is the portal's number of the folder.
///
/// A level the binding does not know yet ranks last (group 255).
#[cfg(feature = "vst3")]
#[must_use]
pub fn vst3_roots(env: &tutti_vst3::search::SearchEnv) -> Vec<Root> {
    use tutti_vst3::search::Level;

    tutti_vst3::search::search_paths(env)
        .into_iter()
        .map(|folder| Root {
            path: folder.path,
            group: match folder.group {
                Level::User => 1,
                Level::Global => 2,
                Level::Application => 3,
                _ => u8::MAX,
            },
            index: folder.index,
            formats: vec![Format::Vst3],
            ..Root::default()
        })
        .collect()
}

/// The standard folders of every compiled-in format, read from this process's environment: the CLAP folders, then
/// the VST 3 ones.
#[must_use]
pub fn standard_roots() -> Vec<Root> {
    let mut roots = Vec::new();
    #[cfg(feature = "clap")]
    roots.extend(clap_roots(&tutti_clap::search::SearchEnv::from_process()));
    #[cfg(feature = "vst3")]
    roots.extend(vst3_roots(&tutti_vst3::search::SearchEnv::from_process()));
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_root_takes_the_roots_place_and_path() {
        let root = Root {
            path: PathBuf::from("/plugins"),
            group: 3,
            index: 7,
            ..Root::default()
        };
        assert_eq!(
            SearchRoot::from(&root),
            SearchRoot {
                path: PathBuf::from("/plugins"),
                group: 3,
                index: 7,
            }
        );
    }
}
