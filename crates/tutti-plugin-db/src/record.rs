use std::path::PathBuf;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::{AttemptId, Failure, Fingerprint, Format, Note, PluginId, Timestamp};

/// One plugin file as a search found it.
///
/// The row's key is [`path`](PluginFile::path); what a loader opens is [`load_path`](PluginFile::load_path).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct PluginFile {
    /// The row key: the file's canonical path (symlinks resolved, absolute). On Windows the verbatim prefix is
    /// removed: `\\?\C:\x` is `C:\x`, `\\?\UNC\srv\share\x` is `\\srv\share\x`, any other `\\?\` path is kept.
    /// For identity, display and dedupe, not for opening.
    pub path: PathBuf,
    /// The path the search found it under: the path a loader or a probe opens. A bundle's module is named after
    /// the found path's stem, so a link `Foo.vst3 -> Foo-1.2.vst3` loads through it and not through `path`.
    pub load_path: PathBuf,
    /// The file's format, from the name the search found.
    pub format: Format,
    /// Where the search found it; orders duplicates.
    pub root: SearchRoot,
    /// What the module file looked like, read while searching and before any attempt.
    pub fingerprint: Fingerprint,
}

/// Where a search found a file, and so where it ranks: smaller is earlier and wins
/// ([`Database::copies`](crate::Database::copies)).
///
/// The db knows the numbers and the rule "smaller wins". A scanner fills them from the formats' own folder orders;
/// the row keeps them, so changing roots later does not reorder old rows.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct SearchRoot {
    /// The folder searched.
    pub path: PathBuf,
    /// The level of the folder (an app's own roots, then the format's user, global and application levels).
    pub group: u8,
    /// The folder's number within its level.
    pub index: u16,
}

/// The db's row: one plugin file and what the latest attempt at it showed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct FileRecord {
    /// The file as read before the attempt.
    pub file: PluginFile,
    /// When the attempt started.
    pub started: Timestamp,
    /// The attempt that wrote this row: what makes a replayed fold the identity.
    pub attempt: AttemptId,
    /// The revision of the scanner that wrote the row: a number the scanner defines and the db stores.
    pub scanner: u32,
    /// What the attempt showed.
    pub status: Status,
}

/// What an attempt showed of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Status {
    /// The file described itself.
    Listed(Contents),
    /// A confirmed or deterministic failure.
    Failed(Failure),
    /// An unconfirmed crash, timeout or interruption with no listing yet.
    Suspected(Failure),
}

/// What a file holds.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Contents {
    /// The plugins, in the file's order. At least one; all of the file's format; no id twice.
    pub plugins: Vec<PluginRecord>,
    /// The format's own factory flag word: stored, never read by the db.
    pub factory_flags: u32,
    /// Facts about this fingerprint that left the listing intact.
    pub notes: Vec<Note>,
}

/// One plugin as its file describes it. Every string is the file's own, stored as given.
///
/// An empty `name` is legal: the specs call it "visible to the user" and require nothing more. A display fallback
/// is the app's.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct PluginRecord {
    /// The plugin's identity.
    pub id: PluginId,
    /// Its name.
    pub name: String,
    /// Its vendor.
    pub vendor: Option<String>,
    /// Its version, as display text: never compared.
    pub version: Option<String>,
    /// Its web page.
    pub url: Option<String>,
    /// Its description.
    pub description: Option<String>,
    /// What the file says about the plugin, raw, in its order: CLAP's features, a VST3 class's sub-categories
    /// split at `|`. Mono, stereo and the like are claims here, not port layouts.
    pub tags: Vec<String>,
}

impl FileRecord {
    /// The row with `file`'s `root` and `load_path`: what a [`Moved`](crate::DiffEntry::Moved) entry's row becomes.
    /// Everything else, the path included, is the row's own.
    #[must_use]
    pub fn moved_to(&self, file: &PluginFile) -> FileRecord {
        let mut row = self.clone();
        row.file.root = file.root.clone();
        row.file.load_path = file.load_path.clone();
        row
    }

    /// Whether `attempt` is already in the row: it wrote the row, or one of its observations or notes holds it.
    /// A fold of an attempt the row contains is the identity.
    pub fn contains_attempt(&self, attempt: AttemptId) -> bool {
        let in_observations =
            |observations: &[crate::Observation]| observations.iter().any(|o| o.attempt == attempt);
        self.attempt == attempt
            || match &self.status {
                Status::Listed(contents) => contents.notes.iter().any(|note| match note {
                    Note::Suspect(observations) => in_observations(observations),
                    Note::UnloadHung { attempt: a } | Note::UnloadCrashed { attempt: a } => {
                        *a == attempt
                    }
                    Note::Skipped { .. } => false,
                }),
                Status::Failed(failure) | Status::Suspected(failure) => {
                    in_observations(&failure.observations)
                }
            }
    }
}
