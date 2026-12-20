//! The plugin database. See the crate README.

mod database;
mod error;
mod failure;
mod fingerprint;
mod id;
mod record;
mod time;

pub use database::{Change, Database, Located};
pub use error::{InvalidKind, InvalidRecord};
pub use failure::{
    Crash, Failure, FailureKind, Interruption, IoKind, Lane, MalformedKind, Note, Observation,
};
pub use fingerprint::{FileStamp, Fingerprint};
pub use id::{AttemptId, ClapId, ClassUid, Format, ParseIdError, PluginId};
pub use record::{Contents, FileRecord, FoundAt, PluginFile, PluginRecord, Status};
pub use time::Timestamp;
