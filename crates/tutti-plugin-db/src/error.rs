use std::error::Error;
use std::fmt;
use std::path::PathBuf;

/// A row [`Database::apply`](crate::Database::apply) refused, and the invariant it breaks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidRecord {
    /// The row's path.
    pub path: PathBuf,
    /// The invariant that does not hold.
    pub kind: InvalidKind,
}

/// A broken invariant of a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InvalidKind {
    /// The row's path is not absolute.
    RelativePath,
    /// A listed plugin's id belongs to another format than the file's.
    FormatMismatch,
    /// One id appears twice in a listing.
    DuplicateId,
    /// A listing holds no plugin.
    EmptyListing,
    /// Two rows of a collection have one path.
    DuplicatePath,
}

impl fmt::Display for InvalidRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let why = match self.kind {
            InvalidKind::RelativePath => "its path is not absolute",
            InvalidKind::FormatMismatch => "a plugin's id is of another format than the file's",
            InvalidKind::DuplicateId => "an id appears twice in its listing",
            InvalidKind::EmptyListing => "its listing holds no plugin",
            InvalidKind::DuplicatePath => "another row has the same path",
        };
        write!(f, "invalid row for {}: {why}", self.path.display())
    }
}

impl Error for InvalidRecord {}
