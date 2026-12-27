//! What both test binaries share: the built server, the plugin files and the figures of the test plugin.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use tempfile::TempDir;
use tutti_plugin_client::{
    Notice, Plugin, RecvTimeoutError, Reply, Report, Reports, Server, Timeouts,
};
use tutti_plugin_db::{ClapId, ClassUid, Format, PluginId};
use tutti_plugin_types::{Host, PluginSource};

/// The server executable cargo built for these tests.
pub(crate) const SERVER: &str = env!("CARGO_BIN_EXE_tutti-plugin-server");

/// A bound on waiting for what must happen: it only guards a hang, and no test asserts that anything is quick.
pub(crate) const LIMIT: Duration = Duration::from_secs(60);

pub(crate) const FORMATS: [Format; 2] = [Format::Clap, Format::Vst3];

/// The answer of a reply that must answer.
#[track_caller]
pub(crate) fn get<T, E: std::error::Error>(reply: Reply<T, E>) -> T {
    answer(reply).unwrap_or_else(|e| panic!("{e}: {:?}", e.source()))
}

/// What a reply answered, a value or an error.
#[track_caller]
pub(crate) fn answer<T, E: std::error::Error>(mut reply: Reply<T, E>) -> Result<T, E> {
    reply.recv_timeout(LIMIT).map_err(|e| match e {
        RecvTimeoutError::Failed(error) => error,
        RecvTimeoutError::Timeout => panic!("the server did not answer"),
    })
}

pub(crate) fn server() -> Server {
    Server::spawn(SERVER, Timeouts::new().with_spawn(LIMIT))
        .recv()
        .expect("the server starts")
}

pub(crate) fn host() -> Host {
    Host::new("tutti-plugin-server tests", "1.0")
}

/// Plugin files of one test, each in the folder of its own.
pub(crate) struct PluginFiles {
    dir: TempDir,
}

/// A plugin file and the id of the plugin in it.
pub(crate) struct File {
    pub(crate) path: PathBuf,
    pub(crate) id: PluginId,
}

impl File {
    pub(crate) fn source(&self) -> PluginSource {
        PluginSource::new(&self.path).with_id(self.id.clone())
    }
}

impl PluginFiles {
    pub(crate) fn new() -> PluginFiles {
        PluginFiles {
            dir: tempfile::tempdir().expect("a temporary folder"),
        }
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// The host's test plugin (`tutti-shared-plugin`).
    pub(crate) fn shared(&self, format: Format) -> File {
        let id = match format {
            Format::Clap => clap_id("tutti.shared"),
            _ => vst3_id(*b"tutti-shared-cmp"),
        };
        File {
            path: self.install("shared", "tutti_shared_plugin", format),
            id,
        }
    }

    pub(crate) fn install(&self, name: &str, library: &str, format: Format) -> PathBuf {
        let extension = match format {
            Format::Clap => "clap",
            _ => "vst3",
        };
        let folder = self.path(&format!("{extension}-{name}"));
        let path = folder.join(format!("{name}.{extension}"));
        // A VST 3 module on macOS is a bundle whose binary the bundle names; elsewhere the library file is the module.
        let module = if cfg!(target_os = "macos") && format == Format::Vst3 {
            path.join("Contents/MacOS").join(name)
        } else {
            path.clone()
        };
        fs::create_dir_all(module.parent().expect("a folder")).expect("a folder");
        fs::copy(built(library), module).expect("a copy of the plugin");
        path
    }
}

pub(crate) fn clap_id(id: &str) -> PluginId {
    PluginId::Clap(ClapId::new(id.to_owned()).expect("a usable CLAP id"))
}

/// The persisted id of a class whose `TUID` holds `bytes`, which on Windows is not the memory order.
pub(crate) fn vst3_id(mut bytes: [u8; 16]) -> PluginId {
    if cfg!(windows) {
        bytes[..4].reverse();
        bytes[4..6].reverse();
        bytes[6..8].reverse();
    }
    PluginId::Vst3(ClassUid::from(bytes))
}

/// The cdylib of the crate `name`, found walking up from the test binary.
fn built(name: &str) -> PathBuf {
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
        .unwrap_or_else(|| panic!("{name} was not found: build it first (`cargo build -p ...`)"))
}

pub(crate) fn load(server: &Server, file: &File) -> Plugin {
    reported(server, file, &host()).0
}

/// A plugin and what the server says of it.
pub(crate) fn reported(server: &Server, file: &File, host: &Host) -> (Plugin, Reports) {
    get(server.load(file.source(), host))
}

/// The notices among the reports not yet read.
#[allow(dead_code, reason = "not every test binary reads them")]
pub(crate) fn taken(reports: &mut Reports) -> Vec<Notice> {
    std::iter::from_fn(|| reports.try_next())
        .filter_map(|report| match report {
            Report::Notice(notice) => Some(notice),
            _ => None,
        })
        .collect()
}
