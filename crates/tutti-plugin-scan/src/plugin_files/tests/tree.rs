//! Plugin files of a temporary tree: fake modules, since a search and a fingerprint load nothing.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::Folder;
use tutti_plugin_db::{Format, SearchResult};

/// Writes `bytes` to `path`, making the folders above it.
pub(crate) fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// A folder over `path` for the formats this build has: `Folder { path, ..Folder::default() }`.
pub(crate) fn folder(path: &Path) -> Folder {
    Folder {
        path: path.to_path_buf(),
        ..Folder::default()
    }
}

/// What a search of `folders` that nothing cancels finds.
pub(crate) fn search(folders: &[Folder]) -> SearchResult {
    crate::find_plugin_files(folders, &mut || false).unwrap()
}

/// `path` as the search makes it: absolute, with no link resolved.
pub(crate) fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap()
}

/// The file the OS loader opens in a VST 3 bundle on this OS, whose module is named `stem`.
pub(crate) fn vst3_module(bundle: &Path, stem: &str) -> PathBuf {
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

/// A VST 3 bundle at `bundle` with a module for this OS, named after the bundle. Returns the module's path.
pub(crate) fn make_vst3(bundle: &Path) -> PathBuf {
    make_vst3_named(bundle, bundle.file_stem().unwrap().to_str().unwrap())
}

/// A VST 3 bundle at `bundle` whose module is named `stem`.
pub(crate) fn make_vst3_named(bundle: &Path, stem: &str) -> PathBuf {
    let module = vst3_module(bundle, stem);
    write(&module, b"module");
    module
}

/// A CLAP plugin at `path`: a file, or on macOS a bundle named after `path`'s stem. Returns the module's path.
pub(crate) fn make_clap(path: &Path) -> PathBuf {
    let module = if cfg!(target_os = "macos") {
        path.join("Contents")
            .join("MacOS")
            .join(path.file_stem().unwrap())
    } else {
        path.to_path_buf()
    };
    write(&module, b"module");
    module
}

/// Sets the modification time of the file at `path` to `secs` after the epoch.
pub(crate) fn set_mtime(path: &Path, secs: u64) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap();
}

/// The `load_path`s of what a search found, relative to `base`, in the order found.
pub(crate) fn paths_of(result: &SearchResult, base: &Path) -> Vec<PathBuf> {
    result
        .files
        .iter()
        .map(|file| file.load_path.strip_prefix(base).unwrap().to_path_buf())
        .collect()
}

/// The format of the one file a search found.
pub(crate) fn only_format(result: &SearchResult) -> Format {
    assert_eq!(result.files.len(), 1, "{result:?}");
    result.files[0].format
}

/// The extension of the first format this build has a binding for.
pub(crate) const EXT: &str = if cfg!(feature = "clap") {
    "clap"
} else {
    "vst3"
};

/// A plugin of the format `path`'s extension names. Returns its module's path.
pub(crate) fn make_plugin(path: &Path) -> PathBuf {
    if path.extension().unwrap() == "clap" {
        make_clap(path)
    } else {
        make_vst3(path)
    }
}

/// The test plugins of the format bindings, copied into trees of the test's own.
///
/// The libraries are not linked into the test: both export the same C symbols, so a test binary can hold one of
/// them at most. They are the `cdylib`s of the dev-dependencies `tutti-clap-test-plugin` and
/// `tutti-vst3-test-plugin`, which cargo builds only on request
/// (`cargo build -p tutti-clap-test-plugin -p tutti-vst3-test-plugin --all-targets`); a missing one fails the test.
pub(crate) mod plugins {
    use std::path::{Path, PathBuf};

    use super::write;

    /// A copy of the CLAP test plugin's library at `path`.
    #[cfg(feature = "clap")]
    pub(crate) fn clap(path: &Path) -> PathBuf {
        copy(&clap_library(), path);
        path.to_path_buf()
    }

    /// A VST 3 bundle at `bundle` holding a copy of the VST 3 test plugin's library.
    #[cfg(feature = "vst3")]
    pub(crate) fn vst3(bundle: &Path) -> PathBuf {
        vst3_holding(bundle, &vst3_library())
    }

    /// A VST 3 bundle at `bundle` holding a copy of the library `library`.
    #[cfg(feature = "vst3")]
    pub(crate) fn vst3_holding(bundle: &Path, library: &Path) -> PathBuf {
        let stem = bundle.file_stem().unwrap().to_str().unwrap();
        vst3_holding_named(bundle, stem, library)
    }

    /// A VST 3 bundle at `bundle` whose module, a copy of `library`, is named `stem`.
    #[cfg(feature = "vst3")]
    pub(crate) fn vst3_holding_named(bundle: &Path, stem: &str, library: &Path) -> PathBuf {
        copy(library, &super::vst3_module(bundle, stem));
        if cfg!(target_os = "macos") {
            // The OS's bundle reader needs a plist that names the executable.
            write(
                &bundle.join("Contents").join("Info.plist"),
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n\
                     <key>CFBundleExecutable</key><string>{stem}</string>\n\
                     <key>CFBundleIdentifier</key><string>invalid.tutti.test</string>\n\
                     <key>CFBundlePackageType</key><string>BNDL</string>\n</dict></plist>\n"
                )
                .as_bytes(),
            );
        }
        bundle.to_path_buf()
    }

    fn copy(from: &Path, to: &Path) {
        write(to, &std::fs::read(from).unwrap());
    }

    /// The path of the CLAP test plugin's library, where the build left it.
    pub(crate) fn clap_library() -> PathBuf {
        built_library("tutti_clap_test_plugin")
    }

    /// The path of the VST 3 test plugin's library, where the build left it.
    pub(crate) fn vst3_library() -> PathBuf {
        built_library("tutti_vst3_test_plugin")
    }

    /// The library of the crate `name`, in the profile directory above the test's executable.
    fn built_library(name: &str) -> PathBuf {
        let file = format!(
            "{}{name}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        );
        let exe = std::env::current_exe().unwrap();
        exe.ancestors()
            .skip(1)
            .map(|dir| dir.join(&file))
            .find(|path| path.is_file())
            .unwrap_or_else(|| {
                panic!(
                    "{file} is not above {}: build the test plugins first (see `tests/scan/plugin_files/tree.rs`)",
                    exe.display()
                )
            })
    }
}

/// The first bytes of an executable image of this OS's format for a processor other than this one: an ELF header on
/// Linux, a thin Mach-O header on macOS, a PE header on Windows. A loader refuses it, and the file's own header says
/// why.
pub(crate) fn foreign_image() -> Vec<u8> {
    let x86_64 = std::env::consts::ARCH == "x86_64";
    let mut bytes;
    if cfg!(target_os = "macos") {
        // `<mach-o/loader.h>`: little-endian `MH_MAGIC_64`, then the `cputype`.
        bytes = vec![0xCF, 0xFA, 0xED, 0xFE];
        let cpu: u32 = if x86_64 { 0x0100_000C } else { 0x0100_0007 };
        bytes.extend(cpu.to_le_bytes());
    } else if cfg!(windows) {
        // PE: `MZ`, `e_lfanew` at 0x3C, then `PE\0\0` and the machine.
        bytes = b"MZ".to_vec();
        bytes.resize(0x3C, 0);
        bytes.extend(0x80u32.to_le_bytes());
        bytes.resize(0x80, 0);
        bytes.extend(b"PE\0\0");
        let machine: u16 = if x86_64 { 0xAA64 } else { 0x8664 };
        bytes.extend(machine.to_le_bytes());
    } else {
        // ELF: `e_ident` with 64-bit, little-endian, then `e_type` and the machine at offset 18.
        bytes = b"\x7fELF\x02\x01\x01".to_vec();
        bytes.resize(16, 0);
        bytes.extend([3, 0]);
        let machine: u16 = if x86_64 { 183 } else { 62 };
        bytes.extend(machine.to_le_bytes());
    }
    bytes.resize(256, 0);
    bytes
}
