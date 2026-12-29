//! A database of the plugins installed on a computer.
//!
//! To find out what is in a plugin file, it has to be opened, which is slow and may crash. An app
//! therefore does it once, and remembers the result in a [`Database`]. This crate holds only the
//! data: it opens no plugins and reads no files. To fill the database, use the `Scanner` of the
//! [`tutti-plugin`](https://github.com/tutti-audio/tutti-plugin) crate.
//!
//! # Overview
//!
//! - A [`Database`] has one [`FileRecord`] for each plugin file. Its [`Status`] says which plugins
//!   the file holds, or why it could not be opened. Beside them it has the plugins that the system
//!   lists itself, the Audio Units.
//! - [`Database::plugins`] lists all plugins, and [`Database::preferred`] finds one by its id.
//! - [`PluginRecord::role`] says what a plugin is for, such as an instrument or an effect.
//! - A [`PluginId`] names a plugin wherever its file is, so store that in your projects and not the
//!   path.
//!
//! # Examples
//!
//! ```
//! use tutti_plugin_db::{Database, PluginId};
//!
//! fn print_plugins(database: &Database) {
//!     for found in database.plugins() {
//!         println!("{} ({})", found.plugin.name, found.plugin.id);
//!     }
//! }
//!
//! fn find_synth(database: &Database) {
//!     let id: PluginId = "clap:com.example.synth".parse().unwrap();
//!     match database.preferred(&id) {
//!         Some(found) => println!("{} is installed", found.plugin.name),
//!         None => println!("it is not installed"),
//!     }
//! }
//! # print_plugins(&Database::new());
//! # find_synth(&Database::new());
//! ```
//!
//! # Saving the database
//!
//! With the `serde` feature you can save a [`Database`] in any format and place you like. A record
//! that [`Database::insert`] would refuse is also refused when it is read back.
//!
//! ```
//! # #[cfg(feature = "serde")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use tutti_plugin_db::Database;
//!
//! let database = Database::new();
//! let text = serde_json::to_string(&database)?;
//! let loaded: Database = serde_json::from_str(&text)?;
//! assert_eq!(loaded, database);
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "serde"))]
//! # fn main() {}
//! ```
//!
//! Write to a temporary file and rename it over the old one, so that a crash while saving leaves
//! the old file whole. If the file is missing or cannot be read, start with an empty database and
//! scan again. The scan then opens every plugin, also those that crashed before.
//!
//! A later version of this crate reads files written by an earlier one of the same release series,
//! if the format stores field names, as JSON does. A binary format such as postcard may stop
//! working with any new version.
//!
//! # For authors of scanners
//!
//! A scanner searches the plugin folders and puts what it finds in a [`SearchResult`].
//! [`SearchResult::diff`] compares that with the database, and returns a [`DiffEntry`] for each
//! file: new, changed, moved, removed and so on. What to do about it is up to the scanner. It then
//! updates the database with [`Database::insert`] and [`Database::remove`]. The plugins of the
//! system's own list go in with [`Database::set_registered`].
//!
//! # Features
//!
//! `serde` (off by default) lets you save and load the database and everything in it.

#![forbid(unsafe_code)]

mod database;
mod error;
mod failure;
mod fingerprint;
mod id;
mod record;
mod role;
mod search;
mod time;

pub use database::{Database, FoundPlugin};
pub use error::{InvalidKind, InvalidRecord};
pub use failure::{
    Crash, Failure, FailureKind, Interruption, IoKind, MalformedKind, Note, Observation,
};
pub use fingerprint::{FileStamp, Fingerprint};
pub use id::{AttemptId, AuId, ClapId, ClassUid, Format, ParseIdError, PluginId};
pub use record::{Contents, FileRecord, PluginFile, PluginRecord, SearchFolder, Status, non_blank};
pub use role::PluginRole;
pub use search::{DiffEntry, SearchResult, Skipped, SkippedKind};
pub use time::Timestamp;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
