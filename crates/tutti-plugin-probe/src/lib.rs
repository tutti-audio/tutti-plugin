//! Describes plugin files in a child process, under time limits: a crash or a hang in a plugin costs one probe, not
//! the app.
//!
//! The decisions are `tutti-plugin-scan`'s: what a probe showed, whose fault a crash is, what to probe next. This
//! crate holds what lives in processes: the child, the parent's handle on it, and the loop that runs many.
//!
//! # The parent
//!
//! A [`Prober`] is a value you configure and then run, as `std::process::Command` is: [`probe`](Prober::probe)
//! blocks until one file's probe ends, and [`sweep`](Prober::sweep) is a [`Sweep`], a blocking iterator over many that
//! yields each result in the order the probes end. Both block, so the app runs them on a thread of its own, never a
//! UI thread; there is no `poll`, no future and no async runtime here. Each result is a [`Probed`] that holds a
//! [`Pending`](tutti_plugin_scan::Pending): the app applies its row to its database and commits it.
//!
//! ```no_run
//! use std::num::NonZeroUsize;
//!
//! use tutti_plugin_db::{Database, Entry, InvalidRecord};
//! use tutti_plugin_probe::{Prober, beside_current_exe};
//! use tutti_plugin_scan::{SentinelDir, to_scan};
//!
//! # fn run(entries: &[Entry], database: &mut Database) -> Result<(), Box<dyn std::error::Error>> {
//! let dir = SentinelDir::open("/var/tmp/my-app/probes")?;
//! let mut prober = Prober::new(beside_current_exe()?, dir);
//! prober.parallel = NonZeroUsize::new(4).unwrap();
//! // On a thread of the app's own: the iterator blocks until each probe ends.
//! for probed in prober.sweep(to_scan(entries, &prober.policy)) {
//!     probed.pending.commit(|outcome| {
//!         if let Ok(record) = &outcome.result {
//!             database.apply(record.change.clone())?;
//!         }
//!         Ok::<(), InvalidRecord>(())
//!     })?;
//! }
//! # Ok(()) }
//! ```
//!
//! # The child
//!
//! The package's binary, `tutti-plugin-probe --dir <sentinel dir> --id <attempt id>`, reads its attempt from the
//! sentinel directory and describes the file with `tutti_plugin_scan::describe`, in this order. The tests cover each
//! step but the first, which only Windows has:
//!
//! 1. On Windows, switches off the crash dialogs and error boxes (`SetErrorMode`, `WerSetFlags`). Other systems have
//!    none to switch off for a process with no window; on macOS a crash is written to the crash reports and shown to
//!    nobody (see `os.rs`).
//! 2. Keeps a private duplicate of its standard input, which its parent holds the other end of: a plugin that closes
//!    descriptor 0 cannot make the watcher read an end of file.
//! 3. Reads the attempt, takes the attempt's lock and starts two threads that end the process by `abort` (which runs
//!    no destructor and takes no loader lock): one when the parent's end of the pipe closes (the parent is gone), the
//!    other when twice the attempt's limit and five seconds have passed (the backstop for a parent that is stopped).
//!    Each records why first.
//! 4. Marks the phase `loading`: the last act before plugin code runs. A failure before this leaves no phase, so the
//!    parent blames nobody.
//! 5. Describes the file, writes the result, marks `unloading` and only then unloads the module. A plugin that hangs
//!    or crashes there has delivered already.
//!
//! The formats the child can open are the features it was built with: `clap`, `vst3`.
//!
//! # Features
//!
//! `clap` and `vst3` (off by default): the child's formats, forwarded to `tutti-plugin-scan`.

#![forbid(unsafe_code)]

mod limits;
mod probed;
mod prober;
mod reaper;
mod start;
mod sweep;

pub use limits::Limits;
pub use probed::Probed;
pub use prober::{Prober, beside_current_exe};
pub use reaper::Reaper;
pub use sweep::{Canceller, Sweep};
