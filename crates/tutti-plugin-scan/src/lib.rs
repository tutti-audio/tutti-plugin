//! Plugin scanning policy: what to probe, whose fault a crash is, and the crash sentinel.
//!
//! Everything that decides is a pure function over values, so a test constructs the inputs and no process or file
//! system is involved:
//!
//! - [`scan_jobs`] picks the files to probe from what [`Database::diff`](tutti_plugin_db::Database::diff) found, and
//!   [`given_up`] lists the ones whose attempts ran out; [`Policy`] holds every number they read.
//! - [`ProbeResult::outcome`] turns what was seen of one attempt (the child's result, the phase it reached, how its
//!   process ended) into the row to record, blaming a plugin only on evidence: one sighting of a crash is a suspect,
//!   and only attempts that ran alone confirm it.
//! - [`role`] reads what a plugin is for from its tags.
//!
//! Beside them is the file system's half, behind the format features (`Root`, `find_plugin_files`,
//! `plugin_file_at`, `describe`), and behind `sentinel` the crash sentinel (`SentinelDir`, `recover`, `Pending`).
//! The crate runs nothing: running the probes is `tutti-plugin-probe`'s.
//!
//! # The flow
//!
//! An app scans in five steps, and data goes one way through them. The next crate down, `tutti-plugin-db`, holds the
//! records; the next one up, `tutti-plugin-probe`, runs step 4 and has the whole flow as one example.
//!
//! 1. **Recover** what the last run left: `recover` reads the sentinel directory and returns a `Pending` for each
//!    attempt whose process is gone (a crash in plugin code, a result the app did not save). Insert the row of each
//!    [`Pending::outcome`], save, and `commit` it. Do this before anything else, so the database holds every
//!    result before the next step compares against it.
//! 2. **Find** the plugin files: `find_plugin_files` over `Root`s (`standard_roots` gives the folders
//!    the formats name, and an app's own root ranks before them). Everything the walk could not use is in
//!    [`SearchResult::skipped`](tutti_plugin_db::SearchResult::skipped), never dropped silently.
//! 3. **Pick**: [`Database::diff`](tutti_plugin_db::Database::diff) the found files against the rows, apply what needs
//!    no process (match the [`DiffEntry`](tutti_plugin_db::DiffEntry): `Moved { file, row }` is
//!    `db.insert(row.moved_to(&file))`, `Removed(row)` is `db.remove(&row.file.path)`), and
//!    [`scan_jobs`] what is left. [`ScanJob::rescan`] is the user's "rescan this plugin".
//! 4. **Probe** each pick in a child process (`tutti-plugin-probe`), which describes the file with `describe` and
//!    leaves the evidence of what happened. [`ProbeResult::outcome`] decides what it means.
//! 5. **Record** each [`Outcome`]: [`Database::insert`](tutti_plugin_db::Database::insert) its [`Record::row`], save
//!    the database, and only then `commit` the `Pending`, which deletes the sentinel. A crash
//!    between the save and the commit is harmless: the next `recover` folds the attempt again and the row does not
//!    change ([`FileRecord::contains_attempt`](tutti_plugin_db::FileRecord::contains_attempt)).
//!
//! Nothing is logged. A sentinel file `commit` could not delete is its error (`Undeleted`); the row is saved all the
//! same. A file `recover` cannot delete stays without a report. The next recovery tries both again.
//!
//! The pure half, picking and judging, as a test of it runs:
//!
//! ```
//! use std::collections::BTreeMap;
//! use std::path::PathBuf;
//! use std::time::Duration;
//! use tutti_plugin_db::{
//!     AttemptId, Database, FileStamp, Fingerprint, Format, PluginFile, SearchResult, SearchRoot, Status,
//!     Timestamp,
//! };
//! use tutti_plugin_scan::{
//!     Attempt, ChildResult, Exit, ExitStatus, NotRecorded, Phase, Policy, ProbeResult, Reason, Record, scan_jobs,
//! };
//!
//! let path = PathBuf::from(if cfg!(windows) { r"C:\clap\a.clap" } else { "/clap/a.clap" });
//! let file = PluginFile {
//!     load_path: path.clone(),
//!     format: Format::Clap,
//!     root: SearchRoot { path: path.parent().unwrap().to_owned(), group: 1, index: 1 },
//!     fingerprint: Fingerprint {
//!         scheme: 1,
//!         module: FileStamp { size: 8, modified: Some(Timestamp { secs: 1, nanos: 0 }), changed: None, identity: None },
//!         companions: BTreeMap::new(),
//!     },
//!     path,
//! };
//! let policy = Policy::default();
//!
//! // A file no row has is new: it is probed, among others.
//! let entries = Database::new().diff(SearchResult { files: vec![file.clone()], ..SearchResult::default() });
//! let picked: Vec<_> = scan_jobs(&entries, &policy).collect();
//! assert_eq!((picked[0].reason, picked[0].alone), (Reason::New, false));
//!
//! let attempt = Attempt {
//!     id: AttemptId::from([7; 16]),
//!     file,
//!     started: Timestamp { secs: 1_000, nanos: 0 },
//!     alone: false,
//!     limit: Duration::from_secs(15),
//! };
//!
//! // A crash inside plugin code, seen once among other probes: a suspect, to be probed again alone.
//! let crashed = ProbeResult {
//!     attempt,
//!     child_result: ChildResult::Missing,
//!     phase: Some(Phase::Loading),
//!     exit: Exit::Exited(ExitStatus::Signal(11)),
//! };
//! let Ok(Record { row, retry_alone }) = crashed.outcome(None, &policy).result else {
//!     panic!("a crash in plugin code is recorded")
//! };
//! assert!(retry_alone && matches!(row.status, Status::Suspected(_)));
//!
//! // No phase recorded at all: no plugin code ran, so nobody is blamed.
//! let no_phase = ProbeResult { phase: None, exit: Exit::Exited(ExitStatus::Code(127)), ..crashed };
//! assert!(matches!(no_phase.outcome(None, &policy).result, Err(NotRecorded::NeverStarted(_))));
//! ```
//!
//! # Threads
//!
//! The crate starts no thread and spawns no process. Its values (`Policy`, `Attempt`, `Outcome`, `Pending`, the
//! sentinel's handles) are `Send` and `Sync` where they can be, and `SentinelDir` is `Clone`. Three kinds of call wait,
//! and an app runs each on a thread of its own, never a UI thread:
//!
//! - the file system's: `find_plugin_files`, `plugin_file_at` and `recover` block as long as the OS takes (a dead
//!   network mount blocks them, and std has no timeout for that);
//! - `describe` loads a plugin's module and runs its code, which may block or crash: only a probe's child process calls
//!   it, and a VST 3 module is opened on the main thread, which the `MainThreadMarker` it takes proves;
//! - on Windows a create or a rename of a sentinel file that an antivirus scanner or an indexer refuses for a moment is
//!   tried again for at most 400 ms.
//!
//! The decisions ([`scan_jobs`], [`ProbeResult::outcome`], [`role`]) never wait. A child process that describes a file
//! hands its phase to a second thread of its own by cloning a `PhaseWriter`.
//!
//! # Errors
//!
//! Nothing a plugin does is an error of this crate: a crash, a hang, a refusal and a malformed plugin are a [`DescribeError`]
//! or an [`Outcome`], and an attempt that taught nothing is [`NotRecorded`] with the reason, which blames nobody. What
//! the file system or the OS refuses is an error value of its own, and each implements [`std::error::Error`] and keeps
//! its cause: `OpenError` (a directory that cannot lock files, which a crash record cannot be kept on), `PluginFileError`
//! (one file that is not a plugin file), [`WireError`] (a frame that does not decode), `Unreadable`
//! (a sentinel `recover` could not read, kept and reported). A search is not an error: what it could not use is in
//! [`SearchResult::skipped`](tutti_plugin_db::SearchResult::skipped). Functions that can fail say so under `# Errors`, and none panics on
//! a value an app builds.
//!
//! # Persistence and compatibility
//!
//! This crate saves no database: that is the app's, over `tutti-plugin-db`'s `serde` feature, and `tutti-plugin-db`
//! states the compatibility rule of that file. What this crate writes are the sentinel's files, in a private
//! `postcard` frame. A frame names the build that wrote it (a hash of this crate's and the database's sources, or their
//! versions where the sources are not at hand), and a reader of another build refuses it ([`WireError::BuildMismatch`])
//! and never misreads it, because the payload is not self-describing. So these files are not an interchange format: they
//! live from an attempt's start to its commit, and are read by the build that wrote them. A sentinel an older build left
//! is reported by `recover` as unreadable and blames nobody; the app deletes it with
//! `SentinelDir::remove_unreadable`. A probe executable of another build than the app, which the app finds in its
//! folder, is refused the same way: it never starts ([`NotRecorded::NeverStarted`]) or its result is unreadable ([`NotRecorded::BadResult`]), and nobody is blamed.
//!
//! [`Attempt`] and [`DescribeError`] derive `Serialize` and `Deserialize` behind `serde`, for tests and for an app that
//! logs them; their shape follows semver and is not what the frames hold.
//!
//! # Features
//!
//! `clap` and `vst3` (off by default): the format's bindings (`tutti-clap`, `tutti-vst3`), its standard folders
//! (`clap_roots`, `vst3_roots`, `standard_roots`), and finding its plugin files. Each gates everything
//! about its format (including `describe`) and nothing about the other; without either, the crate is the pure half.
//!
//! `serde` (off by default): `Serialize` and `Deserialize` for [`Attempt`] and [`DescribeError`], and the records of
//! `tutti-plugin-db` they hold.
//!
//! `sentinel` (off by default; implies `serde`): the crash sentinel, a record on disk of what an attempt was doing,
//! which a crash of the process that ran plugin code, or of the app that waited for it, leaves for the next start
//! to read: `SentinelDir`, `Sentinel`, `recover` and `Pending`, over a private `postcard` frame.

#![forbid(unsafe_code)]

mod clock;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod describe;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod file;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod find;
#[cfg(feature = "sentinel")]
mod frame;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod image;
mod outcome;
mod policy;
mod probe;
mod role;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod roots;
mod scan_job;
#[cfg(feature = "sentinel")]
mod sentinel;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod stamp;

pub use clock::now;
#[cfg(any(feature = "clap", feature = "vst3"))]
pub use describe::{Loaded, describe};
#[cfg(any(feature = "clap", feature = "vst3"))]
pub use file::{PluginFileError, plugin_file_at};
#[cfg(any(feature = "clap", feature = "vst3"))]
pub use find::find_plugin_files;
pub use outcome::{NotRecorded, Outcome, Record};
pub use policy::{Policy, Retries, SCANNER_VERSION};
pub use probe::{
    Attempt, ChildResult, DescribeError, Exit, ExitStatus, Phase, ProbeResult, WireError,
};
pub use role::{Role, role};
#[cfg(feature = "clap")]
pub use roots::clap_roots;
#[cfg(feature = "vst3")]
pub use roots::vst3_roots;
#[cfg(any(feature = "clap", feature = "vst3"))]
pub use roots::{Root, standard_roots};
pub use scan_job::{GivenUp, Reason, ScanJob, cacheable, given_up, keep_loaded, scan_jobs};
#[cfg(feature = "sentinel")]
pub use sentinel::{
    Claim, OpenError, Pending, PhaseWriter, Recovered, Sentinel, SentinelDir, Undeleted,
    Unreadable, UnreadableKind, recover,
};
#[cfg(any(feature = "clap", feature = "vst3"))]
pub use tutti_rt_main_thread::MainThreadMarker;
