//! The fault plugin (`tutti-fault-plugin`), and the programs built for these tests.

use std::fs;
use std::path::{Path, PathBuf};

use tutti_plugin_db::Format;

use crate::support::{File, PluginFiles, SERVER, clap_id, vst3_id};

impl PluginFiles {
    /// The fault plugin in `mode`, under `name`: each name is a library of its own.
    pub(crate) fn fault(&self, format: Format, name: &str, mode: &str) -> File {
        let path = self.install(name, "tutti_fault_plugin", format);
        // The plugin reads the sidecar beside the library file, which in a macOS bundle is inside it.
        let module = if cfg!(target_os = "macos") && format == Format::Vst3 {
            path.join("Contents/MacOS").join(name)
        } else {
            path.clone()
        };
        let mut sidecar = module.into_os_string();
        sidecar.push(".fault");
        fs::write(sidecar, mode).expect("a sidecar");
        let id = match format {
            Format::Clap => clap_id("tutti.fault"),
            _ => vst3_id(*b"tutti-fault-0001"),
        };
        File { path, id }
    }
}

/// The example `name` of this package, which cargo builds beside the server.
pub(crate) fn example(name: &str) -> PathBuf {
    let folder = Path::new(SERVER).parent().expect("a folder");
    let path = folder
        .join("examples")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    assert!(path.is_file(), "{} was not built", path.display());
    path
}

/// The fake server under `name`, which is what it goes by. On Unix a link: a copy is open for
/// writing in the children that other trials start at that moment, until they run their own
/// programs, and no one can run it until then.
pub(crate) fn fake(plugin_files: &PluginFiles, name: &str) -> std::path::PathBuf {
    let path = plugin_files.path(&format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let program = example("plugin-server-fake");
    #[cfg(unix)]
    std::os::unix::fs::symlink(program, &path).expect("a link");
    #[cfg(not(unix))]
    std::fs::copy(program, &path).expect("a copy");
    path
}

/// A setup of 64-frame blocks, with the plugin's default layout.
pub(crate) fn setup_of(plugin: &mut tutti_plugin_client::Plugin) -> tutti_plugin_types::Setup {
    let ports = crate::support::get(plugin.ports());
    tutti_plugin_types::Setup::new(
        tutti_units::SampleRate::HZ_44100,
        tutti_buffers::MaxBlock::new(tutti_units::Samples::new(64)).expect("a block"),
        tutti_plugin_types::Layout::default_for(&ports),
    )
}
