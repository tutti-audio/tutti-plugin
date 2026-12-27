use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::Format;

/// What a host needs to open the test plugin in each format: a copy of its library under the name and layout
/// the format expects, in a directory of their own.
#[derive(Debug)]
pub struct PluginFiles {
    dir: TempDir,
    clap: PathBuf,
    vst3: PathBuf,
}

impl PluginFiles {
    /// Copies the test plugin's library once per format.
    ///
    /// # Panics
    ///
    /// When the library is not built (`cargo build -p tutti-shared-plugin`) or is older than the test plugin's sources:
    /// absence and staleness are failures, never a skip.
    pub fn new() -> PluginFiles {
        PluginFiles::of(&test_plugin_library())
    }

    /// The ARA test plugin's shell in place of the test plugin, copied once per format. Each copy is its own
    /// image, with its own state of the C plugin inside.
    ///
    /// # Panics
    ///
    /// When the library is not built (`cargo build -p tutti-ara-test-shell --lib --examples`): absence is a failure,
    /// never a skip.
    pub fn ara_shell() -> PluginFiles {
        crate::au::register_ara();
        PluginFiles::of(&ara_library())
    }

    /// The fault plugin (`tutti-fault-plugin`, id `tutti.fault`) scripted with `mode`, in place of the test plugin.
    ///
    /// # Panics
    ///
    /// When the library is not built (`cargo build -p tutti-fault-plugin`): absence is a failure, never a skip.
    pub fn fault(mode: &str) -> PluginFiles {
        let plugin_files = PluginFiles::of(&built_library(
            "tutti_fault_plugin",
            "cargo build -p tutti-fault-plugin",
        ));
        // The plugin reads the sidecar beside the library file, which in a macOS bundle is inside it.
        for module in [
            plugin_files.dir().join("shared.clap"),
            vst3_path(plugin_files.dir()),
        ] {
            let mut sidecar = module.into_os_string();
            sidecar.push(".fault");
            fs::write(sidecar, mode).expect("a sidecar");
        }
        plugin_files
    }

    fn of(library: &Path) -> PluginFiles {
        // The Audio Unit is the test plugin linked into this binary, registered in it: no file is installed.
        crate::au::register();
        let dir = tempfile::tempdir().expect("a temporary directory");
        let clap = install(dir.path(), library, Format::Clap);
        let vst3 = install(dir.path(), library, Format::Vst3);
        PluginFiles { dir, clap, vst3 }
    }

    /// The directory of the files.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// Copies the single-component VST 3 test plugin's library beside the others and returns its
    /// path. It is copied once: writing over a library that is loaded ends the process.
    ///
    /// # Panics
    ///
    /// When the library is not built (`cargo build -p tutti-vst3-test-plugin --all-targets`).
    pub fn single_component(&self) -> PathBuf {
        let dir = self.dir().join("single");
        let path = match dir.join("shared.vst3") {
            bundle if cfg!(target_os = "macos") => bundle,
            _ => vst3_path(&dir),
        };
        if path.exists() {
            return path;
        }
        fs::create_dir_all(&dir).expect("a directory");
        let library = built_library(
            "tutti_vst3_test_plugin",
            "cargo build -p tutti-vst3-test-plugin --all-targets",
        );
        install(&dir, &library, Format::Vst3)
    }

    /// The library in [`single_component`](Self::single_component): the file itself, or on macOS the binary inside the
    /// bundle.
    pub fn single_component_library(&self) -> PathBuf {
        self.single_component();
        vst3_path(&self.dir().join("single"))
    }

    /// The path of the test plugin's file in `format`.
    pub fn file(&self, format: Format) -> &Path {
        match format {
            Format::Clap => &self.clap,
            Format::Vst3 => &self.vst3,
            // A unit is loaded by its id alone.
            Format::Au => self.dir(),
        }
    }

    /// The library in `format`'s [`file`](Self::file): the file itself, or on macOS the binary inside a VST 3 bundle,
    /// or for an Audio Unit the library of the ARA test plugin's, as the test plugin's has none.
    pub fn library(&self, format: Format) -> PathBuf {
        match format {
            Format::Clap => self.clap.clone(),
            Format::Vst3 => vst3_path(self.dir()),
            Format::Au => ara_library(),
        }
    }
}

impl Default for PluginFiles {
    fn default() -> PluginFiles {
        PluginFiles::new()
    }
}

/// The library of the crate `name`: the first one found walking up from the running test binary
/// (`target/<profile>/deps`, then `target/<profile>`).
fn built_library(name: &str, build: &str) -> PathBuf {
    let name = format!(
        "{}{name}{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    // A server is started through a link.
    let exe = std::env::current_exe()
        .and_then(|exe| exe.canonicalize())
        .expect("the running executable's path");
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(&name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("{name} was not found: build it first (`{build}`)"))
}

/// The ARA test plugin's cdylib.
pub(crate) fn ara_library() -> PathBuf {
    built_library(
        "tutti_ara_test_shell",
        "cargo build -p tutti-ara-test-shell --lib --examples",
    )
}

/// The test plugin's cdylib, not older than the test plugin's sources.
fn test_plugin_library() -> PathBuf {
    let library = built_library("tutti_shared_plugin", "cargo build -p tutti-shared-plugin");
    let built = modified(&library);
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tutti-shared-plugin/src");
    let newest = newest_in(&sources);
    assert!(
        built >= newest,
        "{} is older than the test plugin's sources: rebuild it (`cargo build -p tutti-shared-plugin`)",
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

/// Copies `library` where `format` finds a plugin file, and returns the path a load opens.
fn install(dir: &Path, library: &Path, format: Format) -> PathBuf {
    let path = match format {
        Format::Clap => dir.join("shared.clap"),
        Format::Vst3 => vst3_path(dir),
        Format::Au => unreachable!("nothing is installed for an Audio Unit"),
    };
    fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    fs::copy(library, &path).expect("a copy of the test plugin");
    // A VST 3 module on macOS is a bundle whose binary the bundle names; elsewhere the library file is the module.
    if cfg!(target_os = "macos") && format.db() == tutti_plugin_db::Format::Vst3 {
        dir.join("shared.vst3")
    } else {
        path
    }
}

fn vst3_path(dir: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        dir.join("shared.vst3/Contents/MacOS/shared")
    } else {
        dir.join("shared.vst3")
    }
}
