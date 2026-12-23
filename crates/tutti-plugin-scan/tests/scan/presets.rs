//! [`Scanner::presets`]: the test plugin's preset provider, crawled in a child, and VST 3's preset folders.

use std::fs;
use std::path::{Path, PathBuf};

#[cfg(feature = "clap")]
mod clap;
#[cfg(feature = "vst3")]
mod vst3;

fn write(folder: &Path, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
    let path = folder.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, content).unwrap();
    path
}
