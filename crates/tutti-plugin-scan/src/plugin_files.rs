//! The file system's half: finding plugin files, reading them and describing them. All of it needs a format's
//! binding.

mod describe;
mod file;
mod find;
mod folders;
mod image;
mod stamp;

pub use describe::{Loaded, describe};
pub use file::{PluginFileError, plugin_file_at};
pub use find::find_plugin_files;
#[cfg(feature = "clap")]
pub use folders::clap_folders;
#[cfg(feature = "vst3")]
pub use folders::vst3_folders;
pub use folders::{Folder, standard_folders};
pub use tutti_rt_main_thread::MainThreadMarker;
