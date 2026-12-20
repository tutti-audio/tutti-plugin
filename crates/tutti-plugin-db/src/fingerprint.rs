use std::collections::BTreeMap;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::Timestamp;

/// What a file looked like when it was described, to tell later whether it changed.
///
/// `module` is the stamp of the module file the loader opens; `companions` are the other files whose change means a
/// different listing (a macOS bundle's `Info.plist`), by name. Scan reads it; the db stores and compares it. The
/// file's path is not part of it: the path is the row's key.
///
/// [`matches`](Fingerprint::matches) is the comparison a rescan decision uses; `==` is structural, for tests.
/// Equality is the only operation, so clock skew does not matter. A same-size, mtime-preserving, in-place
/// replacement (a copy that also restores the times) is undetectable by a fingerprint: an app that cares forces a
/// rescan. On FAT-family and some network file systems times are 1-2 s coarse, and a daylight-saving shift can move
/// FAT times by an hour: a spurious rescan, the safe direction.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Fingerprint {
    /// The way the fingerprint was computed. A stored fingerprint of another scheme never matches.
    pub scheme: u8,
    /// The module file.
    pub module: FileStamp,
    /// The other files that matter, by name.
    pub companions: BTreeMap<String, FileStamp>,
}

/// One file's stamp: what the file system said about it. `None` means the platform could not say.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct FileStamp {
    /// Length in bytes.
    pub size: u64,
    /// Modification time.
    pub modified: Option<Timestamp>,
    /// Status-change time (Unix `ctime`; on Windows the creation time, which a rename-over-replace renews).
    pub changed: Option<Timestamp>,
    /// File identity (Unix inode).
    pub identity: Option<u64>,
}

impl FileStamp {
    /// Equal size; a modification time known on both sides and equal; and equal `changed` and `identity` wherever
    /// both sides have them.
    fn matches(&self, earlier: &FileStamp) -> bool {
        fn agree<T: PartialEq>(a: &Option<T>, b: &Option<T>) -> bool {
            match (a, b) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
        }
        self.size == earlier.size
            && self.modified.is_some()
            && self.modified == earlier.modified
            && agree(&self.changed, &earlier.changed)
            && agree(&self.identity, &earlier.identity)
    }
}

impl Fingerprint {
    /// Whether the file this describes is the one `earlier` described.
    ///
    /// The schemes are equal, and the module and every companion match, each on its own (so an older-dated binary
    /// of equal size is seen); a companion present on one side only is a difference. A stamp matches when its size
    /// is equal, its modification time is known on both sides and equal, and `changed` and `identity` are equal
    /// where both sides have them. A fingerprint with an unknown modification time therefore does not match
    /// itself: such a file is always rescanned.
    pub fn matches(&self, earlier: &Fingerprint) -> bool {
        self.scheme == earlier.scheme
            && self.module.matches(&earlier.module)
            && self.companions.len() == earlier.companions.len()
            && self.companions.iter().all(|(name, stamp)| {
                earlier
                    .companions
                    .get(name)
                    .is_some_and(|before| stamp.matches(before))
            })
    }
}
