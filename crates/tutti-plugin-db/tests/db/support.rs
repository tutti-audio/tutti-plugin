//! Builders the tests share: values, never files.

use std::collections::BTreeMap;

use tutti_plugin_db::{FileStamp, Fingerprint, Timestamp};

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
