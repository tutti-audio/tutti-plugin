use std::collections::BTreeMap;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::Timestamp;

/// What a plugin file looked like when it was scanned. A later scan uses it to tell whether the
/// file has changed.
///
/// To compare two, use [`matches`](Self::matches) and not `==`.
///
/// It does not look at the contents, only at sizes, times and, on Unix, inode numbers. So a change
/// that leaves all of these the same is not noticed. To scan such a file anyway,
/// [remove](crate::Database::remove) it from the database. On some file systems, such as FAT and
/// network drives, times are not exact, so a file can be scanned again although it has not changed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Fingerprint {
    /// How the fingerprint was made. Those with different numbers never match.
    pub scheme: u8,
    /// The file that holds the plugin's code.
    pub module: FileStamp,
    /// Other files that matter, by name, such as the `Info.plist` of a macOS bundle.
    pub companions: BTreeMap<String, FileStamp>,
}

/// The size and times of a file. A value that the operating system does not give is `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct FileStamp {
    /// The size in bytes.
    pub size: u64,
    /// When the contents last changed.
    pub modified: Option<Timestamp>,
    /// When anything about the file last changed (`ctime`). On Windows, when it was created.
    pub changed: Option<Timestamp>,
    /// The file's inode number, on Unix.
    pub identity: Option<u64>,
}

impl FileStamp {
    /// Equal size; a modification time known on both sides and equal; and equal `changed` and
    /// `identity` wherever both sides have them.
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
    /// Returns whether the file has not changed since `earlier`.
    ///
    /// The scheme, the code file and all companions have to match. Two files match if their size
    /// and modification time are the same, and also their other values where both are known. If a
    /// modification time is not known, the result is `false`, even for the same fingerprint, so
    /// such a file is scanned every time.
    ///
    /// # Examples
    ///
    /// A file of another size has changed. One with no modification time never matches, not even
    /// itself:
    ///
    /// ```
    /// use std::collections::BTreeMap;
    /// use tutti_plugin_db::{FileStamp, Fingerprint, Timestamp};
    ///
    /// let fingerprint = |size, modified| Fingerprint {
    ///     scheme: 1,
    ///     module: FileStamp { size, modified, changed: None, identity: None },
    ///     companions: BTreeMap::new(),
    /// };
    /// let noon = Some(Timestamp { secs: 43_200, nanos: 0 });
    /// let before = fingerprint(100, noon);
    ///
    /// assert!(fingerprint(100, noon).matches(&before));
    /// assert!(!fingerprint(200, noon).matches(&before));
    /// assert!(!fingerprint(100, None).matches(&fingerprint(100, None)));
    /// ```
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
