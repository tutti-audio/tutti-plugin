use std::path::PathBuf;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::{AttemptId, Failure, Fingerprint, Format, Note, PluginId, Timestamp};

/// A plugin file that a search found.
///
/// To open it, use [`load_path`](Self::load_path). To name it, use [`path`](Self::path).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct PluginFile {
    /// The full path without symbolic links. The database uses it to tell files apart.
    ///
    /// On Windows `\\?\` at the start is removed where that is possible.
    pub path: PathBuf,
    /// The path to load the plugin from: the one the search found, which may contain symbolic
    /// links.
    ///
    /// This matters because some plugins only load under the name they were installed with.
    pub load_path: PathBuf,
    /// The plugin format, going by the file's name.
    pub format: Format,
    /// The folder that was searched to find it.
    pub folder: SearchFolder,
    /// The size and times of the file, to notice changes.
    pub fingerprint: Fingerprint,
}

/// A folder that was searched for plugins, and how important it is.
///
/// If a plugin is in several folders, the one with the smaller [`group`](Self::group) wins, and
/// then the one with the smaller [`index`](Self::index).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct SearchFolder {
    /// The path of the folder.
    pub path: PathBuf,
    /// What kind of folder it is. Folders your app added come first, then those of the plugin
    /// format, in the format's order.
    pub group: u8,
    /// Its position among the folders of the same kind.
    pub index: u16,
}

/// What the database knows about one plugin file.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct FileRecord {
    /// The file, as it was before it was opened.
    pub file: PluginFile,
    /// When the attempt that this record is from started.
    pub started: Timestamp,
    /// The attempt this record is from.
    pub attempt: AttemptId,
    /// The version number of the scanner that wrote this record.
    pub scanner_version: u32,
    /// The plugins in the file, or why it could not be opened.
    pub status: Status,
}

/// What happened when a plugin file was opened.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Status {
    /// It worked. These are the plugins in the file.
    Listed(Contents),
    /// The file does not work.
    Failed(Failure),
    /// Something went wrong, but it may have been bad luck. The next scans try it again, a few
    /// times.
    Suspected(Failure),
}

/// The plugins in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Contents {
    /// The plugins, in the order the file lists them. There is at least one, and no id is in here
    /// twice.
    pub plugins: Vec<PluginRecord>,
    /// The flags of the file's plugin factory, as the format defines them.
    pub factory_flags: u32,
    /// Problems that did not keep the plugins from being listed.
    pub notes: Vec<Note>,
}

/// Returns `text`, or `None` when it is empty or blank, which is how a plugin says that it gives
/// none. A text field of a [`PluginRecord`] such as its vendor is read this way.
///
/// # Examples
///
/// ```
/// use tutti_plugin_db::non_blank;
///
/// assert_eq!(non_blank("Acme"), Some("Acme"));
/// assert_eq!(non_blank("  "), None);
/// ```
pub fn non_blank<T: AsRef<str>>(text: T) -> Option<T> {
    (!text.as_ref().trim().is_empty()).then_some(text)
}

/// A plugin: its id, its name and what else its file says about it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct PluginRecord {
    /// The id. Store this to find the plugin again.
    pub id: PluginId,
    /// The name. It can be empty; show the id then.
    pub name: String,
    /// Who made it.
    pub vendor: Option<String>,
    /// The version, as text. The form differs from plugin to plugin.
    pub version: Option<String>,
    /// The address of its web page.
    pub url: Option<String>,
    /// A description.
    pub description: Option<String>,
    /// What kind of plugin it is, in the words of its format, such as `instrument` for CLAP or `Fx`
    /// for VST 3. A tag such as `stereo` does not tell you what ports the plugin has.
    pub tags: Vec<String>,
    /// The older plugins this one can replace in a project, as a VST 3 file may say. Look a
    /// plugin's replacement up with [`Database::replacements`](crate::Database::replacements).
    #[cfg_attr(feature = "serde", serde(default))]
    pub replaces: Vec<PluginId>,
}

impl FileRecord {
    /// Returns this record with the folder and load path of `file`. A scanner uses it when the same
    /// file is now found through another folder or link.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_db::{FileRecord, PluginFile};
    ///
    /// fn found_again(record: &FileRecord, file: &PluginFile) -> FileRecord {
    ///     let moved = record.moved_to(file);
    ///     // The folder and load path are the new ones, the plugins are the same.
    ///     assert_eq!(moved.status, record.status);
    ///     moved
    /// }
    /// ```
    #[must_use]
    pub fn moved_to(&self, file: &PluginFile) -> FileRecord {
        let mut record = self.clone();
        record.file.folder = file.folder.clone();
        record.file.load_path = file.load_path.clone();
        record
    }

    /// Returns whether the result of `attempt` is already in this record, so that a scanner does
    /// not add it twice.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_db::{AttemptId, FileRecord};
    ///
    /// fn is_new(record: &FileRecord, attempt: AttemptId) -> bool {
    ///     !record.contains_attempt(attempt)
    /// }
    /// ```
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
                    Note::Skipped { .. } | Note::ReplacesUnread { .. } => false,
                }),
                Status::Failed(failure) | Status::Suspected(failure) => {
                    in_observations(&failure.observations)
                }
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_text_is_not_given() {
        assert_eq!(non_blank(""), None);
        assert_eq!(non_blank("  \t"), None);
        assert_eq!(non_blank(" a "), Some(" a "));
        assert_eq!(non_blank(" ".to_owned()), None);
    }
}
