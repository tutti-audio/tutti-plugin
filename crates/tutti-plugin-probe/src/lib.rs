//! Describes plugin files in a child process, under time limits: a crash or a hang in a plugin costs one probe, not
//! the app.
//!
//! The decisions are `tutti-plugin-scan`'s: what a probe showed, whose fault a crash is, what to probe next. This
//! crate holds what lives in processes: the child, the parent's handle on it, and the loop that runs many.
//!
//! An app uses a `Scanner` (with a format's feature): it searches the folders, opens what is new or changed, and keeps the database up to date a step at a time.
//!
//! # What a scan does
//!
//! 1. **Recover** the attempts an earlier scan left: `tutti_plugin_scan::recover` over the sentinel directory.
//! 2. **Find and pick**: `find_plugin_files`, [`SearchResult::diff`](tutti_plugin_db::SearchResult::diff) and
//!    [`scan_jobs`](tutti_plugin_scan::scan_jobs), which gives the files to probe. A moved file keeps its record and a
//!    removed one loses it, with no process.
//! 3. **Probe**: [`Prober::probe_all`] over them. Each [`ProbeOutput`] it yields holds a
//!    [`Pending`](tutti_plugin_scan::Pending).
//! 4. **Record**: the outcome's record goes into the database, the app saves the database, and only then is the pending
//!    [committed](tutti_plugin_scan::Pending::commit), which deletes the attempt's files. An app that dies between the
//!    save and the commit loses nothing: the next scan folds the attempt again and the record is unchanged. One that dies
//!    before the save loses at most the last step, and the next scan takes it up.
//!
//! # The parent
//!
//! [`Prober::probe_all`] is a [`Probes`], a blocking iterator that yields each result in the order the probes end, and
//! [`Prober::probe`] blocks until one file's probe ends. There is no `poll`, no future and no async runtime here: the
//! app scans on a thread of its own, never a UI thread, and stops it with a [`CancelHandle`].
//!
//! # Limits and files probed alone
//!
//! A probe is killed at its limit ([`Limits::timeout`], and [`Limits::alone_factor`] times that for a file probed
//! alone), and a killed child the OS does not give back within [`Limits::kill_timeout`] is a [`ChildHandle`] on the result. A file
//! whose `alone` is false runs while others do, up to [`Prober::parallel`]; a file whose `alone` is true starts only
//! when nothing else runs. A crash seen among other probes is
//! only a suspect, so the `Probes` probes the file again alone, after the app has the first sighting, before anything
//! is blamed. The limits are judged inside [`Iterator::next`], while it waits: a probe is killed at its limit
//! there, and a child that ended while the app was away from the iterator is a result, never a timeout.
//!
//! # Threads
//!
//! The crate starts one thread per running child, named `tp-wait-<first 8 hex digits of the attempt>`, which blocks on
//! the child's exit; the [`Probes`] owns it and joins it when it has the child's result. Nothing else is started and
//! nothing runs between calls: a `Probes` that nobody calls does nothing, and a child that has run too long is killed
//! only inside a call. A [`Probes`], a [`ProbeOutput`], a [`ChildHandle`] and a [`Prober`] are `Send`; a [`CancelHandle`] is also
//! `Clone` and `Sync`. Dropping a `Probes`, like [`CancelHandle::cancel`], gives up on every running child (it marks the
//! attempt cancelled, kills the child and waits at most [`Limits::kill_timeout`] for the OS to give it back) and blames no
//! plugin. A child the OS does not give back leaves its waiter thread running until the OS lets go of it; the
//! thread is detached when a [`ChildHandle`] or a `Probes` is dropped, and each such child costs one. A plugin's own
//! grandchildren are not killed with it.
//!
//! The child is its own process group on Unix, so a Ctrl-C in the app's terminal reaches the app and not the probes.
//!
//! # Errors
//!
//! Probing returns no `Result`: what goes wrong with a probe is a value of its own, in the [`ProbeOutput`] the call yields.
//! A plugin that crashes, hangs or refuses is a record to record. A probe that taught nothing about the plugin
//! (a child that could not be started, one that never began, a result that could not be read, a cancelled `Probes`) is an
//! [`NotRecorded`](tutti_plugin_scan::NotRecorded) outcome with the reason, which blames nobody; committing it deletes
//! its files and records nothing. The calls that can fail are around the probe: `SentinelDir::open` (a directory that cannot lock files)
//! and the app's own save: an app whose save failed does not [`commit`](tutti_plugin_scan::Pending::commit), which keeps the
//! attempt's files for the next recovery.
//!
//! # Persistence and compatibility
//!
//! The probe keeps no database and writes no cache: the app owns both, and `tutti-plugin-db` states the rule for the
//! saved database. What lives on disk here is the sentinel directory, whose files last from an attempt's start to
//! its [`commit`](tutti_plugin_scan::Pending::commit). They are written in a private frame that names the build that
//! wrote it, so the child and the app must be the same build: the app is best its own
//! probe, by calling [`run`] when it was [started as one](started_as_probe). A child of another build, or a sentinel an older build left,
//! is refused, never misread: the attempt is not recorded and no plugin is blamed, and the leftover is reported by
//! `recover` as unreadable. A probe that is a program of its own is rebuilt with the app.
//!
//! # The child
//!
//! A program [started as a probe](started_as_probe), with `--dir <sentinel dir> --id <attempt id>`,
//! calls [`run`], which reads its attempt from the
//! sentinel directory and describes the file with `tutti_plugin_scan::describe`, in this order. The tests cover each
//! step but the first, which only Windows has:
//!
//! 1. On Windows, switches off the crash dialogs and error boxes (`SetErrorMode`, `WerSetFlags`). Other systems have
//!    none to switch off for a process with no window; on macOS a crash is written to the crash reports and shown to
//!    nobody (see `tutti_plugin_child::suppress_error_ui`).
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

mod cancel;
mod child;
mod child_handle;
#[cfg_attr(
    not(any(feature = "clap", feature = "vst3")),
    path = "describe_none.rs"
)]
mod describe;
mod limits;
mod os;
mod probe_output;
mod prober;
mod probes;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod scanner;
mod start;

pub use cancel::CancelHandle;
pub use child::{run, started_as_probe};
pub use child_handle::ChildHandle;
pub use limits::Limits;
pub use probe_output::ProbeOutput;
pub use prober::Prober;
pub use probes::Probes;
#[cfg(any(feature = "clap", feature = "vst3"))]
pub use scanner::{NotScanned, Scan, Scanned, Scanner};
