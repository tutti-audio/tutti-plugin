//! The file system's half: finding plugin files, reading them and describing them. All of it needs a format's
//! binding.

mod describe;
mod file;
mod find;
mod image;
mod roots;
mod stamp;

pub use describe::{Loaded, describe};
pub use file::{PluginFileError, plugin_file_at};
pub use find::find_plugin_files;
#[cfg(feature = "clap")]
pub use roots::clap_roots;
#[cfg(feature = "vst3")]
pub use roots::vst3_roots;
pub use roots::{Root, standard_roots};
pub use tutti_rt_main_thread::MainThreadMarker;
