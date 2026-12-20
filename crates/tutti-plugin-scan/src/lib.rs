//! Plugin scanning policy: what to probe and whose fault a crash is.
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
//! `serde` (off by default): `Serialize` and `Deserialize` for [`Attempt`] and [`Finding`].

#![forbid(unsafe_code)]

mod clock;
mod outcome;
mod policy;
mod probe;
mod role;
mod to_scan;

pub use clock::now;
pub use outcome::{Outcome, Record, Unrecorded};
pub use policy::{Policy, Retries, SCANNER};
pub use probe::{Attempt, Delivery, Ended, ExitStatus, Finding, Phase, ProbeResult, WireError};
pub use role::{Role, role};
pub use to_scan::{LeftKind, ToScan, Why, cacheable, keep_loaded, left_unscanned, to_scan};
