//! Values the tests share.

use std::path::PathBuf;

use tutti_plugin_db::{
    ClapId, ClassUid, FileStamp, Fingerprint, Format, PluginFile, PluginId, SearchRoot,
};
use tutti_rt_main_thread::MainThreadMarker;

/// The marker a load takes.
pub(crate) fn main_thread() -> MainThreadMarker {
    // SAFETY: the test harness has no main thread; the marker is proof only, and a test is the one place the
    // repository makes it unchecked.
    unsafe { MainThreadMarker::new_unchecked() }
}

/// A file of `format` that names a path that is not there.
pub(crate) fn file(format: Format) -> PluginFile {
    let path = PathBuf::from(if cfg!(windows) {
        "C:\\absent\\x"
    } else {
        "/absent/x"
    });
    PluginFile {
        path: path.clone(),
        load_path: path.clone(),
        format,
        root: SearchRoot {
            path: path.parent().unwrap().to_owned(),
            group: 1,
            index: 0,
        },
        fingerprint: Fingerprint {
            scheme: 1,
            module: FileStamp {
                size: 0,
                modified: None,
                changed: None,
                identity: None,
            },
            companions: Default::default(),
        },
    }
}

pub(crate) fn clap_id() -> PluginId {
    PluginId::Clap(ClapId::new("com.example.plugin".to_owned()).unwrap())
}

pub(crate) fn vst3_id() -> PluginId {
    PluginId::Vst3(ClassUid::from([7; 16]))
}
