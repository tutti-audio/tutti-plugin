//! The plugins the tests that start children open: the format bindings' test plugins and the fault plugin, copied
//! into a folder of the test's own. The unit tests and the integration tests both include this file.
//!
//! The libraries are `cdylib`s cargo builds on request (`cargo build -p tutti-clap-test-plugin -p
//! tutti-vst3-test-plugin --all-targets` and `cargo build -p tutti-fault-plugin`); a missing one fails the test.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tutti_plugin_db::Format;

/// A bound on waiting for an event that must happen: it only guards a hang, and no test asserts that it is quick.
pub(crate) const HANG_GUARD: Duration = Duration::from_secs(120);

/// Waits until `ready` holds. The event is a file the test or a child makes, so the polls are a millisecond apart.
pub(crate) fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < HANG_GUARD, "waited for {what} for ever");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The formats this build opens.
pub(crate) fn formats() -> Vec<Format> {
    let mut formats = Vec::new();
    if cfg!(feature = "clap") {
        formats.push(Format::Clap);
    }
    if cfg!(feature = "vst3") {
        formats.push(Format::Vst3);
    }
    formats
}

/// A plugin file in a tree, and the sidecar that scripts the fault plugin when it is one.
#[derive(Clone, Debug)]
pub(crate) struct Plugin {
    /// The plugin's path as it was made, no link resolved.
    pub(crate) path: PathBuf,
    pub(crate) format: Format,
    sidecar: PathBuf,
}

impl Plugin {
    /// Scripts the plugin: what it does the next time a child loads it.
    pub(crate) fn mode(&self, text: &str) {
        fs::write(&self.sidecar, text).unwrap();
    }

    /// Replaces the plugin's module with the format's own test plugin: the file an app finds changed.
    pub(crate) fn become_test_plugin(&self) {
        let sidecar = self.sidecar.to_str().unwrap();
        let module = sidecar.strip_suffix(".fault").unwrap();
        // A new file, as an installer makes: macOS kills a process that loads a signed library whose file was
        // written over after another had loaded it.
        fs::remove_file(module).unwrap();
        fs::copy(test_library(self.format), module).unwrap();
    }

    /// Replaces the plugin's module with the built library of the crate `name`.
    #[allow(dead_code, reason = "the integration tests use it")]
    pub(crate) fn become_library(&self, name: &str) {
        let sidecar = self.sidecar.to_str().unwrap();
        let module = sidecar.strip_suffix(".fault").unwrap();
        fs::remove_file(module).unwrap();
        fs::copy(library(name), module).unwrap();
    }

    /// Deletes the plugin file, as an uninstaller does.
    pub(crate) fn remove(&self) {
        if self.path.is_dir() {
            fs::remove_dir_all(&self.path).unwrap();
        } else {
            fs::remove_file(&self.path).unwrap();
        }
    }
}

/// A folder to copy plugins into.
pub(crate) struct Tree {
    folder: PathBuf,
}

impl Tree {
    pub(crate) fn new(folder: impl Into<PathBuf>) -> Tree {
        Tree {
            folder: folder.into(),
        }
    }

    /// The fault plugin in `format`, named `name` and scripted by `mode`.
    pub(crate) fn fault(&self, format: Format, name: &str, mode: &str) -> Plugin {
        let plugin = self.copy(format, name, &library("tutti_fault_plugin"));
        plugin.mode(mode);
        plugin
    }

    /// The format's own test plugin, named `name`.
    pub(crate) fn test_plugin(&self, format: Format, name: &str) -> Plugin {
        self.copy(format, name, &test_library(format))
    }

    /// A copy of `library` as a plugin file of `format`.
    fn copy(&self, format: Format, name: &str, library: &Path) -> Plugin {
        let (path, module) = match format {
            // On macOS a CLAP plugin is a bundle too, whose plist names the executable: a plain file there is not a
            // module, and a search does not take it.
            Format::Clap if cfg!(target_os = "macos") => {
                let bundle = self.folder.join(format!("{name}.clap"));
                let module = bundle.join("Contents").join("MacOS").join(name);
                write_info_plist(&bundle, name);
                (bundle, module)
            }
            Format::Clap => {
                let path = self.folder.join(format!("{name}.clap"));
                (path.clone(), path)
            }
            _ => {
                let bundle = self.folder.join(format!("{name}.vst3"));
                let module = vst3_module(&bundle, name);
                write_info_plist(&bundle, name);
                (bundle, module)
            }
        };
        fs::create_dir_all(module.parent().unwrap()).unwrap();
        fs::copy(library, &module).unwrap();
        let mut sidecar = module.into_os_string();
        sidecar.push(".fault");
        Plugin {
            path,
            format,
            sidecar: sidecar.into(),
        }
    }
}

fn test_library(format: Format) -> PathBuf {
    match format {
        Format::Clap => library("tutti_clap_test_plugin"),
        _ => library("tutti_vst3_test_plugin"),
    }
}

/// The file the OS loader opens in a VST 3 bundle on this OS, whose module is named `stem`.
fn vst3_module(bundle: &Path, stem: &str) -> PathBuf {
    let arch = std::env::consts::ARCH;
    let contents = bundle.join("Contents");
    if cfg!(target_os = "macos") {
        contents.join("MacOS").join(stem)
    } else if cfg!(windows) {
        let folder = if arch == "aarch64" { "arm64" } else { arch };
        contents
            .join(format!("{folder}-win"))
            .join(format!("{stem}.vst3"))
    } else {
        contents
            .join(format!("{arch}-linux"))
            .join(format!("{stem}.so"))
    }
}

/// The plist the OS's bundle reader needs on macOS (a CLAP or VST 3 bundle), which names the executable.
fn write_info_plist(bundle: &Path, stem: &str) {
    if cfg!(target_os = "macos") {
        fs::create_dir_all(bundle.join("Contents")).unwrap();
        fs::write(
            bundle.join("Contents").join("Info.plist"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n\
                 <key>CFBundleExecutable</key><string>{stem}</string>\n\
                 <key>CFBundleIdentifier</key><string>invalid.tutti.test</string>\n\
                 <key>CFBundlePackageType</key><string>BNDL</string>\n</dict></plist>\n"
            ),
        )
        .unwrap();
    }
}

/// The library of the crate `name`, in the profile directory above the test's executable.
fn library(name: &str) -> PathBuf {
    above_the_test(&format!(
        "{}{name}{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ))
}

/// The built file `file`, in a folder above the test's executable.
pub(crate) fn above_the_test(file: &str) -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(file))
        .find(|path| path.is_file())
        .unwrap_or_else(|| {
            panic!(
                "{file} is not above {}: build the test plugins first (see `tests/common/tree.rs`)",
                exe.display()
            )
        })
}
