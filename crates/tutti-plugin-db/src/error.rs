use std::error::Error;
use std::fmt;
use std::path::Path;

use crate::FileRecord;

/// Why [`Database::insert`](crate::Database::insert) refused a record. It holds the record, and
/// [`into_record`](Self::into_record) returns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidRecord {
    record: FileRecord,
    kind: InvalidKind,
}

impl InvalidRecord {
    pub(crate) fn new(record: FileRecord, kind: InvalidKind) -> Self {
        InvalidRecord { record, kind }
    }

    /// Returns the path of the refused record.
    pub fn path(&self) -> &Path {
        &self.record.file.path
    }

    /// Returns what is wrong with the record.
    pub fn kind(&self) -> InvalidKind {
        self.kind
    }

    /// Returns the refused record.
    pub fn record(&self) -> &FileRecord {
        &self.record
    }

    /// Returns the refused record by value.
    ///
    /// # Examples
    ///
    /// Take the record back, to fix it or report it:
    ///
    /// ```
    /// use tutti_plugin_db::{Database, FileRecord};
    ///
    /// fn add(database: &mut Database, record: FileRecord) -> Option<FileRecord> {
    ///     match database.insert(record) {
    ///         Ok(_) => None,
    ///         Err(refused) => {
    ///             println!("{refused}");
    ///             Some(refused.into_record())
    ///         }
    ///     }
    /// }
    /// ```
    pub fn into_record(self) -> FileRecord {
        self.record
    }
}

/// What is wrong with a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InvalidKind {
    /// The path is not absolute.
    RelativePath,
    /// The format has no plugin files: an Audio Unit is
    /// [registered](crate::Database::set_registered).
    NoFileFormat,
    /// A plugin's id is of another format than the file.
    FormatMismatch,
    /// The same plugin id is in the file twice.
    DuplicateId,
    /// The file is said to be fine but holds no plugin.
    EmptyListing,
    /// Two records have the same path.
    DuplicatePath,
}

impl fmt::Display for InvalidRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let why = match self.kind {
            InvalidKind::RelativePath => "its path is not absolute",
            InvalidKind::NoFileFormat => "its format has no plugin files",
            InvalidKind::FormatMismatch => "a plugin's id is of another format than the file's",
            InvalidKind::DuplicateId => "an id appears twice in its listing",
            InvalidKind::EmptyListing => "its listing holds no plugin",
            InvalidKind::DuplicatePath => "another record has the same path",
        };
        write!(f, "invalid record for {}: {why}", self.path().display())
    }
}

impl Error for InvalidRecord {}
