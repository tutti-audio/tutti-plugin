//! Values the tests share.

use std::path::PathBuf;

use tutti_plugin_db::{ClapId, ClassUid, PluginId};
use tutti_rt_main_thread::MainThreadMarker;

/// The marker a load takes.
pub(crate) fn main_thread() -> MainThreadMarker {
    // SAFETY: the test harness has no main thread; the marker is proof only, and a test is the one place the
    // repository makes it unchecked.
    unsafe { MainThreadMarker::new_unchecked() }
}

/// A path that is not there.
pub(crate) fn absent() -> PathBuf {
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
