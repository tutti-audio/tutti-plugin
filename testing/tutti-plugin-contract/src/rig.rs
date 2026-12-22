use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use tutti_plugin_db::{FileStamp, Fingerprint, PluginFile, SearchRoot};

use crate::Format;

/// What a host needs to open the witness in each format that is on: a copy of its library under the name and layout
/// the format expects, in a directory of the rig's own, and the file that names it.
#[derive(Debug)]
pub struct Rig {
    dir: TempDir,
    files: Vec<(Format, PluginFile)>,
}

impl Rig {
    /// Copies the witness's library once per format that is on.
    ///
    /// # Panics
    ///
    /// When the library is not built (`cargo build -p tutti-shared-plugin`) or is older than the witness's sources:
    /// absence and staleness are failures, never a skip.
    pub fn new() -> Rig {
        let library = witness_library();
        let dir = tempfile::tempdir().expect("a temporary directory");
        let files = Format::ALL
            .iter()
            .map(|&format| (format, install(dir.path(), &library, format)))
            .collect();
        Rig { dir, files }
    }

    /// The rig's directory.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// The witness's file in `format`.
    ///
    /// # Panics
    ///
    /// When `format` is not on.
    pub fn file(&self, format: Format) -> &PluginFile {
        &self
            .files
            .iter()
            .find(|(f, _)| *f == format)
            .expect("the format is on")
            .1
    }

    /// A file of `format` at `path`, which holds whatever the caller put there.
    pub fn file_at(&self, format: Format, path: PathBuf) -> PluginFile {
        plugin_file(self.dir.path(), format, path)
    }
}

impl Default for Rig {
    fn default() -> Rig {
        Rig::new()
    }
}

/// Copies the single-component VST 3 test plugin's library into `rig` and names it.
#[cfg(feature = "vst3")]
pub(crate) fn single_component(rig: &Rig) -> PluginFile {
    let dir = rig.dir().join("single");
    fs::create_dir_all(&dir).expect("a directory");
    let library = built_library(
        "tutti_vst3_test_plugin",
        "cargo build -p tutti-vst3-test-plugin --all-targets",
    );
    install(&dir, &library, Format::Vst3)
}

/// The library of the crate `name`: the first one found walking up from the running test binary
/// (`target/<profile>/deps`, then `target/<profile>`).
fn built_library(name: &str, build: &str) -> PathBuf {
    let name = format!(
        "{}{name}{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let exe = std::env::current_exe().expect("the running executable's path");
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(&name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("{name} was not found: build it first (`{build}`)"))
}

/// The witness's cdylib, not older than the witness's sources.
fn witness_library() -> PathBuf {
    let library = built_library("tutti_shared_plugin", "cargo build -p tutti-shared-plugin");
    let built = modified(&library);
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tutti-shared-plugin/src");
    let newest = newest_in(&sources);
    assert!(
        built >= newest,
        "{} is older than the witness's sources: rebuild it (`cargo build -p tutti-shared-plugin`)",
        library.display()
    );
    library
}

fn modified(path: &Path) -> std::time::SystemTime {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn newest_in(dir: &Path) -> std::time::SystemTime {
    let mut newest = std::time::SystemTime::UNIX_EPOCH;
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("a directory entry").path();
        let time = if path.is_dir() {
            newest_in(&path)
        } else {
            modified(&path)
        };
        newest = newest.max(time);
    }
    newest
}

/// Copies `library` where `format` finds a plugin file, and names it.
fn install(dir: &Path, library: &Path, format: Format) -> PluginFile {
    let path = match format {
        #[cfg(feature = "clap")]
        Format::Clap => dir.join("shared.clap"),
        #[cfg(feature = "vst3")]
        Format::Vst3 => vst3_path(dir),
    };
    fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    fs::copy(library, &path).expect("a copy of the witness");
    // A VST 3 module on macOS is a bundle whose binary the bundle names; elsewhere the library file is the module.
    let found = if cfg!(target_os = "macos") && format.db() == tutti_plugin_db::Format::Vst3 {
        dir.join("shared.vst3")
    } else {
        path
    };
    plugin_file(dir, format, found)
}

#[cfg(feature = "vst3")]
fn vst3_path(dir: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        dir.join("shared.vst3/Contents/MacOS/shared")
    } else {
        dir.join("shared.vst3")
    }
}

fn plugin_file(dir: &Path, format: Format, path: PathBuf) -> PluginFile {
    let size = fs::metadata(&path).map_or(0, |m| m.len());
    PluginFile {
        path: path.clone(),
        load_path: path,
        format: format.db(),
        root: SearchRoot {
            path: dir.to_owned(),
            group: 1,
            index: 0,
        },
        fingerprint: Fingerprint {
            scheme: 1,
            module: FileStamp {
                size,
                modified: None,
                changed: None,
                identity: None,
            },
            companions: Default::default(),
        },
    }
}
