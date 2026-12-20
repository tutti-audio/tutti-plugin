//! The plugin database: plain records of plugin files, what each file holds, and what failed to load.
//!
//! The crate is data and the questions one asks of data. It loads no code, touches no file system, starts no thread,
//! names no format's binding and decides nothing: a scanner (`tutti-plugin-scan`) fills it and chooses what to
//! probe, a host reads it.
//!
//! - **Identity** is the format and the id the format gives: [`PluginId`] (`clap:<id>`, `vst3:<32 HEX>`). A path is
//!   not part of it, so a plugin that moves keeps its id.
//! - **A row is a file**, not a plugin ([`FileRecord`], keyed by the file's path): a crash happens before any id is
//!   known. A row is [`Status::Listed`] with its plugins, [`Status::Failed`] or [`Status::Suspected`], and a failure
//!   holds the [`Observation`]s that back it, not an opinion of whose fault it is.
//! - **One write**: [`Database::apply`] of a [`Change`]. [`Database::diff`] compares a [`Found`] (what a search
//!   found) with the rows and answers [`Entry`] facts; [`Database::copies`] and [`Database::resolve`] answer which
//!   file an id is at.
//!
//! ```
//! use std::collections::BTreeMap;
//! use std::path::PathBuf;
//! use tutti_plugin_db::{
//!     AttemptId, Change, Contents, Database, FileRecord, FileStamp, Fingerprint, Format, FoundAt, PluginFile,
//!     PluginId, PluginRecord, Status, Timestamp,
//! };
//!
//! let id: PluginId = "clap:com.example.synth".parse()?;
//! let path = PathBuf::from(if cfg!(windows) { r"C:\clap\synth.clap" } else { "/clap/synth.clap" });
//! let row = FileRecord {
//!     file: PluginFile {
//!         load_path: path.clone(),
//!         path: path.clone(),
//!         format: Format::Clap,
//!         found: FoundAt { group: 1, index: 1, root: path.parent().unwrap().to_owned() },
//!         fingerprint: Fingerprint {
//!             scheme: 1,
//!             module: FileStamp { size: 1024, modified: Some(Timestamp { secs: 1, nanos: 0 }), changed: None, identity: None },
//!             companions: BTreeMap::new(),
//!         },
//!     },
//!     started: Timestamp { secs: 2, nanos: 0 },
//!     attempt: AttemptId::from([1; 16]),
//!     scanner: 1,
//!     status: Status::Listed(Contents {
//!         plugins: vec![PluginRecord {
//!             id: id.clone(),
//!             name: "Synth".to_owned(),
//!             vendor: None,
//!             version: None,
//!             url: None,
//!             description: None,
//!             tags: vec!["instrument".to_owned()],
//!         }],
//!         factory_flags: 0,
//!         notes: Vec::new(),
//!     }),
//! };
//!
//! let mut db = Database::new();
//! db.apply(Change::Put(row))?;
//! assert_eq!(db.resolve(&id).map(|found| found.row.file.path.as_path()), Some(path.as_path()));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Features
//!
//! `serde` (off by default): `Serialize` and `Deserialize` for every record and for [`Database`], which reads
//! through `TryFrom<Vec<FileRecord>>` so a document cannot build a row that [`Database::apply`] would refuse. The
//! app picks the format and the medium and writes the file atomically; there is no `save` or `load`. A cache that
//! does not decode (a newer release, a damaged file, a path from another OS) is a cue to start empty and rescan,
//! which costs the failure history: a plugin that crashed is probed again. Within a release series the serialized
//! shape only grows, so a self-describing format (JSON, RON, TOML) survives upgrades.

#![forbid(unsafe_code)]

mod database;
mod error;
mod failure;
mod fingerprint;
mod found;
mod id;
mod record;
mod time;

pub use database::{Change, Database, Located};
pub use error::{InvalidKind, InvalidRecord};
pub use failure::{
    Crash, Failure, FailureKind, Interruption, IoKind, Lane, MalformedKind, Note, Observation,
};
pub use fingerprint::{FileStamp, Fingerprint};
pub use found::{Entry, Found, Skipped, SkippedKind};
pub use id::{AttemptId, ClapId, ClassUid, Format, ParseIdError, PluginId};
pub use record::{Contents, FileRecord, FoundAt, PluginFile, PluginRecord, Status};
pub use time::Timestamp;
