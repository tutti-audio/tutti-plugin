//! Builders the tests share: values, never files.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use tutti_plugin_db::{
    AttemptId, ClapId, ClassUid, Contents, Failure, FailureKind, FileRecord, FileStamp,
    Fingerprint, Format, Observation, PluginFile, PluginId, PluginRecord, SearchFolder, Status,
    Timestamp,
};

/// An absolute path on the OS the test runs on.
pub(crate) fn abs(rest: &str) -> PathBuf {
    let folder = if cfg!(windows) { "C:\\" } else { "/" };
    PathBuf::from(folder).join(rest)
}

pub(crate) fn ts(secs: i64) -> Timestamp {
    Timestamp { secs, nanos: 0 }
}

/// A stamp with every part known.
pub(crate) fn stamp() -> FileStamp {
    FileStamp {
        size: 4096,
        modified: Some(ts(1_000)),
        changed: Some(ts(2_000)),
        identity: Some(77),
    }
}

pub(crate) fn fingerprint() -> Fingerprint {
    Fingerprint {
        scheme: 1,
        module: stamp(),
        companions: BTreeMap::new(),
    }
}

pub(crate) fn clap_id(id: &str) -> PluginId {
    PluginId::Clap(ClapId::new(id.to_owned()).unwrap())
}

pub(crate) fn vst3_id(n: u8) -> PluginId {
    PluginId::Vst3(ClassUid::from([n; 16]))
}

pub(crate) fn attempt(n: u8) -> AttemptId {
    AttemptId::from([n; 16])
}

pub(crate) fn plugin(id: PluginId) -> PluginRecord {
    PluginRecord {
        name: format!("plugin {id}"),
        id,
        vendor: None,
        version: None,
        url: None,
        description: None,
        tags: Vec::new(),
        replaces: Vec::new(),
    }
}

/// A plugin file at `path` (found as `path` itself) with the default fingerprint.
pub(crate) fn file(path: &str, format: Format, group: u8, index: u16) -> PluginFile {
    let path = abs(path);
    let folder = path.parent().unwrap().to_owned();
    PluginFile {
        load_path: path.clone(),
        path,
        format,
        folder: SearchFolder {
            path: folder,
            group,
            index,
        },
        fingerprint: fingerprint(),
    }
}

pub(crate) fn record(file: PluginFile, status: Status) -> FileRecord {
    FileRecord {
        file,
        started: ts(10),
        attempt: attempt(1),
        scanner_version: 1,
        status,
    }
}

pub(crate) fn contents(plugins: Vec<PluginRecord>) -> Contents {
    Contents {
        plugins,
        factory_flags: 0,
        notes: Vec::new(),
    }
}

/// A listed record whose plugins have these ids.
pub(crate) fn listed(file: PluginFile, ids: &[PluginId]) -> FileRecord {
    record(
        file,
        Status::Listed(contents(ids.iter().cloned().map(plugin).collect())),
    )
}

pub(crate) fn observation(attempt_n: u8, kind: FailureKind) -> Observation {
    Observation {
        attempt: attempt(attempt_n),
        at: ts(i64::from(attempt_n)),
        kind,
        alone: false,
    }
}

pub(crate) fn failure(kind: FailureKind, observations: Vec<Observation>) -> Failure {
    Failure {
        kind,
        first: ts(1),
        last: ts(2),
        attempts: 1,
        observations,
        message: None,
    }
}

pub(crate) fn failed(file: PluginFile, kind: FailureKind) -> FileRecord {
    record(file, Status::Failed(failure(kind, Vec::new())))
}

pub(crate) fn timed_out() -> FailureKind {
    FailureKind::TimedOut {
        limit: Duration::from_secs(15),
    }
}
