//! Finding presets: the bounds and the walk of a folder both formats share, the crawl of what a
//! CLAP plugin declares and the VST 3 preset folders.

#[cfg(feature = "clap")]
pub(super) mod clap;
#[cfg(feature = "vst3")]
pub(super) mod vst3;

mod found;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::time::Instant;

pub(crate) use found::{Crawl, Found};

use tutti_plugin_db::PluginRecord;

use crate::{CancelHandle, Presets};

/// The presets of a VST 3 plugin in `folders`: nothing of the plugin is loaded. `None` in a build
/// with no VST 3.
pub(crate) fn installed_presets(
    folders: &[PresetFolder],
    plugin: &PluginRecord,
    crawl: &Crawl,
    cancel: &CancelHandle,
    search_deadline: Option<Instant>,
) -> Option<Presets> {
    #[cfg(feature = "vst3")]
    {
        let mut found = Found::new(crawl).with_search_deadline(search_deadline);
        vst3::search(folders, plugin, cancel, &mut found);
        Some(found.into_presets())
    }
    #[cfg(not(feature = "vst3"))]
    {
        let _ = (folders, plugin, crawl, cancel, search_deadline);
        None
    }
}

/// A folder an app or a format gives to search for VST 3 presets, and whose presets are in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PresetFolder {
    /// The folder that holds `<company>/<plugin name>`.
    pub(crate) path: std::path::PathBuf,
    /// Its presets are the user's own.
    pub(crate) user: bool,
    /// Its presets came with a plugin or an app.
    pub(crate) factory: bool,
}

/// The standard VST 3 preset folders of this process's environment; none in a build with no VST 3.
pub(crate) fn standard_preset_folders() -> Vec<PresetFolder> {
    #[cfg(feature = "vst3")]
    return vst3::folders(&tutti_vst3::SearchEnv::from_process());
    #[cfg(not(feature = "vst3"))]
    Vec::new()
}

/// Whether `path` has the extension `extension`: in any case on Windows, exactly elsewhere.
fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension().is_some_and(|found| match cfg!(windows) {
        true => found.eq_ignore_ascii_case(extension),
        false => found == extension,
    })
}
