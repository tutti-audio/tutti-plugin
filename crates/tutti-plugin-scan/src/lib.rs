//! Plugin scanning policy: what to probe, whose fault a crash is, and the crash sentinel.
//!
//! Everything that decides is a pure function over values, so a test constructs the inputs and no process or file
//! system is involved:
//!
//! - [`to_scan`] picks the files to probe from what [`Database::diff`](tutti_plugin_db::Database::diff) found, and
//!   [`left_unscanned`] lists the ones whose attempts ran out; [`Policy`] holds every number they read.
//! - [`ProbeResult::outcome`] turns what was seen of one attempt (the child's result, the phase it reached, how its
//!   process ended) into the row to record, blaming a plugin only on evidence: one sighting of a crash is a suspect,
//!   and only attempts that ran alone confirm it.
//! - [`role`] reads what a plugin is for from its tags.
//!
//! The crate spawns no process and starts no thread, and waits on nothing but a file the OS holds for a moment (on
//! Windows a refused create or rename is tried again for at most 400 ms) and the file system itself; running the
//! probes is a later crate's. The format bindings come in behind per-format features, and with them the file
//! system's half: `Root` and the roots of each format, `find_plugin_files` (the one walk) and
//! `plugin_file_at` (one known path), which read the fingerprints [`Database::diff`](tutti_plugin_db::Database::diff)
//! compares. Both block as long as the OS takes, so an app runs them on a thread of its own. `describe` loads one
//! file's module and copies what it lists (`Held`), which runs plugin code: a probe's child process calls it.
//!
//! The sentinel's frames name the build that wrote them; in a workspace checkout that build id hashes the
//! database's sources, from a registry its version only.
//!
//! ```
//! use std::collections::BTreeMap;
//! use std::path::PathBuf;
//! use std::time::Duration;
//! use tutti_plugin_db::{
//!     AttemptId, Change, FileStamp, Fingerprint, Format, FoundAt, Lane, PluginFile, Status, Timestamp,
//! };
//! use tutti_plugin_scan::{Attempt, Delivery, Ended, ExitStatus, Phase, Policy, ProbeResult, Record, Unrecorded};
//!
//! let path = PathBuf::from(if cfg!(windows) { r"C:\clap\a.clap" } else { "/clap/a.clap" });
//! let file = PluginFile {
//!     load_path: path.clone(),
//!     format: Format::Clap,
//!     found: FoundAt { group: 1, index: 1, root: path.parent().unwrap().to_owned() },
//!     fingerprint: Fingerprint {
//!         scheme: 1,
//!         module: FileStamp { size: 8, modified: Some(Timestamp { secs: 1, nanos: 0 }), changed: None, identity: None },
//!         companions: BTreeMap::new(),
//!     },
//!     path,
//! };
//! let attempt = Attempt {
//!     id: AttemptId::from([7; 16]),
//!     file,
//!     started: Timestamp { secs: 1_000, nanos: 0 },
//!     lane: Lane::Shared,
//!     limit: Duration::from_secs(15),
//! };
//! let policy = Policy::default();
//!
//! // A crash inside plugin code, seen once among other probes: a suspect, to be probed again alone.
//! let crashed = ProbeResult {
//!     attempt,
//!     delivery: Delivery::Missing,
//!     phase: Some(Phase::Loading),
//!     ended: Ended::Exited(ExitStatus::Signal(11)),
//! };
//! let Ok(Record { change: Change::Put(row), retry_alone }) = crashed.outcome(None, &policy).result else {
//!     panic!("a crash in plugin code is recorded")
//! };
//! assert!(retry_alone && matches!(row.status, Status::Suspected(_)));
//!
//! // No phase recorded at all: no plugin code ran, so nobody is blamed.
//! let no_phase = ProbeResult { phase: None, ended: Ended::Exited(ExitStatus::Code(127)), ..crashed };
//! assert!(matches!(no_phase.outcome(None, &policy).result, Err(Unrecorded::NeverStarted(_))));
//! ```
//!
//! # Features
//!
//! `clap` and `vst3` (off by default): the format's bindings (`tutti-clap`, `tutti-vst3`), its standard folders
//! (`clap_roots`, `vst3_roots`, `standard_roots_from_process`), and finding its plugin files. Each gates everything
//! about its format (including `describe`) and nothing about the other; without either, the crate is the pure half.
//!
//! `serde` (off by default): `Serialize` and `Deserialize` for [`Attempt`] and [`Finding`].
//!
//! `sentinel` (off by default; implies `serde`): the crash sentinel, a record on disk of what an attempt was doing,
//! which a crash of the process that ran plugin code, or of the app that waited for it, leaves for the next start
//! to read: `SentinelDir`, `Sentinel`, `recover` and `Pending`, over a private `postcard` wire.

#![forbid(unsafe_code)]

mod clock;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod describe;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod file;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod find;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod image;
mod outcome;
mod policy;
mod probe;
mod role;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod roots;
#[cfg(feature = "sentinel")]
mod sentinel;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod stamp;
mod to_scan;
#[cfg(feature = "sentinel")]
mod wire;

pub use clock::now;
#[cfg(any(feature = "clap", feature = "vst3"))]
pub use describe::{Held, describe};
#[cfg(any(feature = "clap", feature = "vst3"))]
pub use file::{PluginFileError, plugin_file_at};
#[cfg(any(feature = "clap", feature = "vst3"))]
pub use find::find_plugin_files;
pub use outcome::{Outcome, Record, Unrecorded};
pub use policy::{Policy, Retries, SCANNER};
pub use probe::{Attempt, Delivery, Ended, ExitStatus, Finding, Phase, ProbeResult, WireError};
pub use role::{Role, role};
#[cfg(feature = "clap")]
pub use roots::clap_roots;
#[cfg(feature = "vst3")]
pub use roots::vst3_roots;
#[cfg(any(feature = "clap", feature = "vst3"))]
pub use roots::{Root, standard_roots_from_process};
#[cfg(feature = "sentinel")]
pub use sentinel::{
    Claimed, OpenError, Pending, PhaseWriter, Recovered, Sentinel, SentinelDir, Unreadable,
    UnreadableKind, recover,
};
pub use to_scan::{LeftKind, ToScan, Why, cacheable, keep_loaded, left_unscanned, to_scan};
#[cfg(any(feature = "clap", feature = "vst3"))]
pub use tutti_rt_main_thread::MainThreadMarker;
