//! The plugin files on disk: finding them, reading their fingerprints and opening them. Opening one runs its code, so
//! only a child process calls [`describe`](fn@describe).

mod describe;
mod file;
mod find;
mod folders;
mod image;
mod presets;
mod stamp;

#[cfg(test)]
mod tests;

pub(crate) use describe::{describe, list_presets};
#[cfg(test)]
pub(crate) use file::{PluginFileError, read_plugin_file};
pub(crate) use find::find_plugin_files;
#[cfg(all(test, feature = "clap"))]
pub(crate) use folders::clap_folders;
#[cfg(all(test, feature = "vst3"))]
pub(crate) use folders::vst3_folders;
pub(crate) use folders::{Folder, standard_folders};
pub(crate) use presets::{Crawl, PresetFolder, installed_presets, standard_preset_folders};
