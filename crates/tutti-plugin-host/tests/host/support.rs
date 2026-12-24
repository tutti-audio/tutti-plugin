//! Values the tests share.

use std::path::PathBuf;

use tutti_plugin_db::{ClapId, ClassUid, PluginId};
use tutti_plugin_host::{Plugin, TryRecvError};
use tutti_plugin_types::{Error, Host, PluginSource};
use tutti_rt_main_thread::MainThreadMarker;

/// The marker a load takes.
pub(crate) fn main_thread() -> MainThreadMarker {
    // SAFETY: the test harness has no main thread; the marker is proof only, and a test is the one place the
    // repository makes it unchecked.
    unsafe { MainThreadMarker::new_unchecked() }
}

/// The error of loading `id` from a file that is not there.
pub(crate) fn load_absent(id: PluginId, host: &str) -> Error {
    let source = PluginSource::new(absent()).with_id(id);
    failure(Plugin::load(source, &Host::new(host, "1"), main_thread()).try_recv())
}

/// The error of a call that failed.
pub(crate) fn failure<T: std::fmt::Debug>(answer: Result<T, TryRecvError>) -> Error {
    match answer.expect_err("the call failed") {
        TryRecvError::Failed(error) => error,
        TryRecvError::Empty => panic!("no answer at once"),
    }
}

/// A path that is not there.
fn absent() -> PathBuf {
    PathBuf::from(if cfg!(windows) {
        "C:\\absent\\x"
    } else {
        "/absent/x"
    })
}

pub(crate) fn clap_id() -> PluginId {
    PluginId::Clap(ClapId::new("com.example.plugin".to_owned()).unwrap())
}

pub(crate) fn vst3_id() -> PluginId {
    PluginId::Vst3(ClassUid::from([7; 16]))
}
