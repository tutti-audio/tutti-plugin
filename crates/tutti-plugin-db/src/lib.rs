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
//! - **Two writes**: [`Database::insert`] and [`Database::remove`], as a map's. [`Database::diff`] compares a [`SearchResult`] (what a search
//!   found) with the rows and answers [`DiffEntry`] facts; [`Database::copies`] and [`Database::preferred`] answer which
//!   file an id is at.
//!
//! # What it is for
//!
//! A host that lists the plugins installed on a machine cannot load every file at start-up: loading runs the
//! plugin's code, which is slow and may crash. It remembers instead what an earlier scan found, and this crate is
//! that memory. A scanner fills it (`tutti-plugin-scan` decides what to probe and `tutti-plugin-probe` probes it out of
//! process); a host reads it, and a host that only reads depends on this crate alone.
//!
//! # The flow
//!
//! 1. **Restore.** Read the app's saved database ([Persistence](#persistence)) or start with [`Database::new`].
//! 2. **Compare.** [`Database::diff`] takes what a search found ([`SearchResult`], built by the scanner and plain data) and
//!    answers one [`DiffEntry`] per path: new, changed, unchanged, moved, removed, or kept because the search could not
//!    see below a folder. The entries are facts; what to probe because of them is the scanner's.
//! 3. **Apply.** What needs no probe the app matches: `DiffEntry::Moved { file, row }` is
//!    `db.insert(row.moved_to(&file))` ([`FileRecord::moved_to`]) and `DiffEntry::Removed(row)` is
//!    `db.remove(&row.file.path)`. What a probe learned is a row the scanner built, for [`Database::insert`].
//! 4. **Read.** [`files`](Database::files), [`plugins`](Database::plugins), [`get`](Database::get),
//!    [`preferred`](Database::preferred) and [`copies`](Database::copies); none touches the file system, so a read is a
//!    record of the last scan and says nothing of what is on disk now.
//! 5. **Save.** Write the database wherever the app keeps it.
//!
//! The database is a value, as a `BTreeMap` is: `&mut` to write, `&self` to read, [`Clone`] for a snapshot, no
//! globals and no interior mutability.
//!
//! # Threads
//!
//! The crate starts no thread and never blocks. [`Database`] and every record are `Send + Sync + Clone`, so any
//! number of threads may read one at once. A thread that writes needs exclusive access, which the app provides as it
//! would for any value: a lock around it, or a worker that owns it and sends clones as snapshots.
//!
//! # Errors
//!
//! A call that refuses a value says why, in a type that implements [`std::error::Error`] or, where there is one
//! reason, in an `Option`: [`Database::insert`] (and [`Database::try_from`] over rows) returns an [`InvalidRecord`]
//! naming the row's path and the broken invariant ([`InvalidKind`]), giving the row back, and leaves the database as it was; parsing an id
//! returns a [`ParseIdError`]; [`ClapId::new`] is `None` for a blank id or one with a NUL. Everything else is
//! infallible: a path that is not a row is `None`, an id with no listed copy resolves to `None`. No call panics on a
//! value an app builds.
//!
//! # Example
//!
//! A scan's result is a row to [`insert`](Database::insert); once applied, the plugin's id resolves to its file.
//!
//! ```
//! use std::collections::BTreeMap;
//! use std::path::PathBuf;
//! use tutti_plugin_db::{
//!     AttemptId, Contents, Database, FileRecord, FileStamp, Fingerprint, Format, PluginFile,
//!     PluginId, PluginRecord, SearchRoot, Status, Timestamp,
//! };
//!
//! let id: PluginId = "clap:com.example.synth".parse()?;
//! let path = PathBuf::from(if cfg!(windows) { r"C:\clap\synth.clap" } else { "/clap/synth.clap" });
//! let row = FileRecord {
//!     file: PluginFile {
//!         load_path: path.clone(),
//!         path: path.clone(),
//!         format: Format::Clap,
//!         root: SearchRoot { path: path.parent().unwrap().to_owned(), group: 1, index: 1 },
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
//! db.insert(row)?;
//! assert_eq!(db.preferred(&id).map(|copy| copy.file.file.path.as_path()), Some(path.as_path()));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Persistence
//!
//! With the `serde` feature every record and [`Database`] derive `Serialize` and `Deserialize`, and the app picks the
//! format and the medium: there is no `save` or `load` here and no file format of the crate's own. A [`Database`]
//! serializes as the sequence of its rows in path order and reads back through `TryFrom<Vec<FileRecord>>`, so a
//! document cannot build a row that [`Database::insert`] would refuse: it is an error in the format's own type, carrying
//! the [`InvalidRecord`]'s text. The same holds for a [`Timestamp`] with `nanos` of a second or more, an id that does
//! not parse and one path in two rows.
//!
//! Write the file atomically (a temporary file in the target's directory, synced, then renamed over it) so a crash
//! mid-save leaves the old file whole. A missing or damaged file is an ordinary start: `Database::new()`.
//!
//! ```
//! # #[cfg(feature = "serde")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use tutti_plugin_db::{Database, Timestamp};
//!
//! // The app's format here is JSON; the crate has no opinion.
//! let text = serde_json::to_string(&Database::new())?;
//! assert_eq!(text, "[]");
//! assert_eq!(serde_json::from_str::<Database>(&text)?, Database::new());
//!
//! // A document is checked as it is read: a value out of its range is an error, never a bad record.
//! assert!(serde_json::from_str::<Timestamp>(r#"{"secs":0,"nanos":1000000000}"#).is_err());
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "serde"))]
//! # fn main() {}
//! ```
//!
//! # Compatibility
//!
//! The serialized shape follows semver, as any Rust type does. Within a release series it only grows: a field added
//! later is optional in the document (an absent `Option` reads as `None`), so a cache an earlier release of the series
//! wrote reads in a self-describing format (JSON, RON, TOML). A breaking release may change the shape, and a binary
//! format (postcard, bincode) does not survive any change. So a cache that does not decode (another series, a damaged
//! file, a path from another OS) is the app's cue to start empty and rescan, setting the old file aside. That costs the
//! failure history: a plugin that crashed is probed again, and a crash is confirmed again only by
//! the launches the scanner's policy asks for. A fingerprint of another
//! [`scheme`](Fingerprint::scheme) never matches, which rescans the file.
//!
//! The names of this release are plain ones (renamed 2026-12-20): a cache written under the earlier names does not
//! decode, with no promise of compatibility across that rename. The serialized fields are the Rust fields:
//! [`Observation::alone`] (was `lane`), [`PluginFile::root`] (was `found`) with [`SearchRoot::path`] (was `root`) in
//! it, and [`Failure::observations`] (was `seen`); a file's row keeps its [`Status`] variants. Such a cache is an ordinary start: empty, then a rescan.
//!
//! # Features
//!
//! `serde` (off by default): `Serialize` and `Deserialize` for every record and for [`Database`].

#![forbid(unsafe_code)]

mod database;
mod error;
mod failure;
mod fingerprint;
mod id;
mod record;
mod search;
mod time;

pub use database::{Database, PluginInFile};
pub use error::{InvalidKind, InvalidRecord};
pub use failure::{
    Crash, Failure, FailureKind, Interruption, IoKind, MalformedKind, Note, Observation,
};
pub use fingerprint::{FileStamp, Fingerprint};
pub use id::{AttemptId, ClapId, ClassUid, Format, ParseIdError, PluginId};
pub use record::{Contents, FileRecord, PluginFile, PluginRecord, SearchRoot, Status};
pub use search::{DiffEntry, SearchResult, Skipped, SkippedKind};
pub use time::Timestamp;
