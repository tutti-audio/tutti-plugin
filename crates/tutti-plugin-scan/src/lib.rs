//! Finds the CLAP, VST 3 and Audio Unit plugins installed on a computer, and keeps a database of
//! them up to date.
//!
//! To know what is in a plugin file, it has to be opened, and a broken plugin can crash or hang. A
//! [`Scanner`] therefore opens each file in a child process, under a time limit: a plugin that
//! crashes is recorded as failed, and the app keeps running.
//!
//! # Getting started
//!
//! The child is a program that calls [`run_child`] when it was [started as one](started_as_child).
//! That can be the app itself:
//!
//! ```no_run
//! use tutti_plugin_scan::Scanner;
//! use tutti_plugin_scan::tutti_plugin_db::Database;
//!
//! fn main() -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
//!     // Must come first in `main`.
//!     if tutti_plugin_scan::started_as_child() {
//!         return Ok(tutti_plugin_scan::run_child().into());
//!     }
//!
//!     let mut database = Database::new();
//!     let scanner = Scanner::new(std::env::current_exe()?, "scan-state")?.with_standard_folders();
//!     for step in scanner.scan(&mut database) {
//!         println!("{step:?}");
//!     }
//!     Ok(std::process::ExitCode::SUCCESS)
//! }
//! ```
//!
//! Scan your own folder too, and give slow plugins more time:
//!
//! ```no_run
//! use std::time::Duration;
//! use tutti_plugin_scan::{Limits, Scanner};
//!
//! # fn run(program: &std::path::Path) -> std::io::Result<()> {
//! let limits = Limits {
//!     timeout: Duration::from_secs(30),
//!     ..Limits::default()
//! };
//! let scanner = Scanner::new(program, "scan-state")?
//!     .with_standard_folders()
//!     .with_folder("/home/me/plugins")
//!     .with_limits(limits);
//! # let _ = scanner;
//! # Ok(())
//! # }
//! ```
//!
//! An app uses this crate through `tutti-plugin`, as its `scan` module, which also turns the app
//! into its own child.
//!
//! # What a scan does
//!
//! A *child* is a second process, whose only job is to open one plugin file.
//!
//! 1. It takes up what an earlier scan left: a result that was not saved, or a crash.
//! 2. It searches the folders and compares what it finds with the database. A moved file keeps its
//!    record and a removed one loses it, with no child. With the `au` feature, a scan of the
//!    standard folders also takes over macOS's list of Audio Units, which says what each is, so
//!    none is opened.
//! 3. It opens what is new or changed, and what failed and may have been unlucky, each file in a
//!    child.
//! 4. It puts each answer in the database, one step at a time, so that the app can save after each.
//!
//! A crash seen while other files were being opened is only a suspect: the file is opened again
//! alone before it is blamed. A child that could not be started, or a result that could not be
//! read, blames no plugin.
//!
//! # Waiting
//!
//! A [`Scan`] is a [`Stream`](futures_core::Stream) of steps: await them in async code, or block
//! for them with [`Scan::wait_next`] or a `for` loop. [`Scan::wait_next_timeout`] blocks for a
//! limited time. [`Scanner::presets`] returns a
//! [`Reply`](tutti_plugin_types::Reply), which is a future and has `wait` too. No async runtime is
//! needed, and nothing has to be polled for a limit to hold.
//!
//! # Threads
//!
//! A scan has a thread, `tp-scan`, that starts the children and kills those that have run too long,
//! and a thread, `tp-search`, that searches the folders. Each running child has one that blocks on
//! its exit, `tp-wait-<first 8 hex digits of the attempt>`. A list of presets is made on
//! `tp-presets`.
//!
//! A [`CancelHandle`] stops a scan and a list of presets from another thread. Dropping the [`Scan`]
//! stops it too. Neither blames a plugin. A plugin's own grandchildren are not killed with its
//! child.
//!
//! # Presets
//!
//! [`Scanner::presets`] lists the presets installed for one plugin of the database. A CLAP plugin
//! says itself where its presets are, so it is asked in a child process, as a file is scanned. VST
//! 3 presets are `.vstpreset` files in fixed folders, which are read without loading the plugin. An
//! Audio Unit is loaded in a child process and asked for the ones it comes with.
//!
//! # What is on disk
//!
//! The database is the app's to save (`tutti-plugin-db` states the compatibility rule of that
//! file). The scanner writes only its state folder: what each running child was doing, deleted once
//! the app has the result. Those files are read by the build that wrote them, so the child and the
//! app must be the same build; a child or a file of another build is refused and blames nobody.
//!
//! # Features
//!
//! `clap` and `vst3` (off by default): the formats of plugin files. At least one is required.
//!
//! `au` (off by default): the Audio Units of macOS, beside them. It does nothing elsewhere.

// The unit tests make a `MainThreadMarker` on their own threads, which `describe` takes; the library has no
// `unsafe`.
#![cfg_attr(not(test), forbid(unsafe_code))]
#![cfg_attr(test, deny(unsafe_code))]

#[cfg(not(any(feature = "clap", feature = "vst3")))]
compile_error!(
    "tutti-plugin-scan needs a format of plugin files: enable the `clap` or the `vst3` feature"
);

mod cancel;
mod child;
mod clock;
mod finished;
mod limits;
mod plugin_files;
mod presets;
mod prober;
mod probes;
mod registered;
mod rules;
mod scan;
mod scan_threads;
mod scanner;
mod sentinel;
mod start;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod threads_tests;

pub use cancel::CancelHandle;
pub use child::{run_child, started_as_child};
pub use limits::Limits;
pub use presets::{Preset, PresetLimit, Presets, PresetsError, SkippedPreset};
pub use scan::{NotScanned, Scan, ScanIter, Scanned};
pub use scanner::Scanner;
// What a scan is read with as a stream.
pub use futures_core;
pub use tutti_plugin_db;
pub use tutti_plugin_db::{Database, Skipped, Status};
pub use tutti_plugin_types;

use clock::now;
use finished::Finished;
use plugin_files::{
    Crawl, Folder, PresetFolder, describe, find_plugin_files, installed_presets, list_presets,
    standard_folders, standard_preset_folders,
};
use prober::Prober;
use probes::{Job, Probes};
use registered::registered_plugins;
use rules::{
    Attempt, ChildResult, DescribeError, Evidence, Exit, ExitStatus, FrameError, NotRecorded,
    Outcome, Phase, Policy, Retries, SCANNER_VERSION, ScanJob, Task, Verdict, scan_jobs,
};
use sentinel::{Pending, PhaseWriter, Sentinel, SentinelDir, UnreadableKind, recover};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
