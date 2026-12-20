//! The probe child: describes one plugin file for its parent and exits.
//!
//! `tutti-plugin-probe --dir <sentinel dir> --id <attempt id>`: everything else is the attempt in `<id>.input`. The
//! steps are a straight line, and the tests cover each but the Windows dialog settings; see the crate's documentation.
//!
//! Exit code 2 is a failure of the probe's own setup, 3 a result it could not deliver; the parent finds no phase for
//! the first and reads the second as the child's being abandoned, so neither is blamed on the plugin.
#![deny(unsafe_code)]

mod os;

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use tutti_plugin_db::AttemptId;
use tutti_plugin_scan::{Attempt, PhaseWriter, Sentinel, SentinelDir};

/// The setup failed before plugin code could run.
const SETUP_FAILED: u8 = 2;
/// Plugin code ran and its result could not be delivered.
const NOT_DELIVERED: u8 = 3;

/// The room the backstop adds to twice the attempt's limit.
const BACKSTOP_SLACK: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => ExitCode::from(code),
    }
}

fn run() -> Result<(), u8> {
    let main_thread = main_thread().ok_or(SETUP_FAILED)?;
    os::suppress_error_ui();
    let parent = os::private_stdin().map_err(|_| SETUP_FAILED)?;
    let (dir, id) = parse(std::env::args_os().skip(1)).ok_or(SETUP_FAILED)?;
    let dir = SentinelDir::open(dir).map_err(|_| SETUP_FAILED)?;
    let attempt = dir.read_attempt(id).map_err(|_| SETUP_FAILED)?;
    let sentinel = dir.lock(&attempt).map_err(|_| SETUP_FAILED)?;
    // The watchers start before `loading` is marked: a thread that cannot start is a setup failure, not a crash.
    watch_parent(parent, sentinel.phase_writer()).map_err(|_| SETUP_FAILED)?;
    backstop(&attempt, sentinel.phase_writer()).map_err(|_| SETUP_FAILED)?;
    // The last act before plugin code runs.
    sentinel.mark_loading().map_err(|_| SETUP_FAILED)?;

    describe(main_thread, &attempt, &sentinel)
}

/// The `--dir` and `--id` of the command line.
fn parse(mut args: impl Iterator<Item = OsString>) -> Option<(PathBuf, AttemptId)> {
    let (mut dir, mut id) = (None, None);
    while let Some(flag) = args.next() {
        match flag.to_str()? {
            "--dir" => dir = Some(PathBuf::from(args.next()?)),
            "--id" => id = Some(args.next()?.to_str()?.parse().ok()?),
            _ => return None,
        }
    }
    Some((dir?, id?))
}

/// Ends the process, recording why, when the parent's end of the pipe closes: the parent is gone. A read that fails
/// for any reason but an interruption counts as the pipe's end: a plugin that makes descriptor 0 non-blocking (the
/// private duplicate shares its file description) ends its own probe this way, unblamed and unlisted. `abort` runs no
/// atexit handler and no static destructor, and so takes no loader lock that a plugin hung in a static initialiser
/// holds.
fn watch_parent(mut parent: std::fs::File, phases: PhaseWriter) -> io::Result<()> {
    thread::Builder::new()
        .name("tp-parent".into())
        .spawn(move || {
            let mut byte = [0u8];
            // The parent writes nothing: a read that returns is the end of the pipe, or its failure.
            loop {
                match parent.read(&mut byte) {
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    _ => break,
                }
            }
            let _ = phases.mark_abandoned();
            std::process::abort()
        })
        .map(drop)
}

/// Ends the process, recording why, when twice the attempt's limit and a slack have passed: the backstop for a
/// parent that is stopped or whose clock does not count a suspend.
fn backstop(attempt: &Attempt, phases: PhaseWriter) -> io::Result<()> {
    let wait = attempt
        .limit
        .saturating_mul(2)
        .saturating_add(BACKSTOP_SLACK);
    thread::Builder::new()
        .name("tp-backstop".into())
        .spawn(move || {
            thread::sleep(wait);
            let _ = phases.mark_expired();
            std::process::abort()
        })
        .map(drop)
}

/// The proof that this is the process's main thread, which the formats' modules are opened on.
#[cfg(any(feature = "clap", feature = "vst3"))]
type MainThread = tutti_plugin_scan::MainThreadMarker;

/// A build with no format opens no module, so there is no main thread to prove.
#[cfg(not(any(feature = "clap", feature = "vst3")))]
struct MainThread;

#[cfg(any(feature = "clap", feature = "vst3"))]
fn main_thread() -> Option<MainThread> {
    MainThread::new()
}

#[cfg(not(any(feature = "clap", feature = "vst3")))]
fn main_thread() -> Option<MainThread> {
    Some(MainThread)
}

/// Describes the file, delivers the result and only then unloads the module.
#[cfg(any(feature = "clap", feature = "vst3"))]
fn describe(main_thread: MainThread, attempt: &Attempt, sentinel: &Sentinel) -> Result<(), u8> {
    let loaded = tutti_plugin_scan::describe(&attempt.file, main_thread);
    write_result(sentinel, loaded.result())?;
    sentinel.mark_unloading().map_err(|_| NOT_DELIVERED)?;
    loaded.unload(main_thread);
    Ok(())
}

/// A build with no format's binding opens nothing: every file is one it cannot use.
#[cfg(not(any(feature = "clap", feature = "vst3")))]
fn describe(_: MainThread, _attempt: &Attempt, sentinel: &Sentinel) -> Result<(), u8> {
    use tutti_plugin_db::FailureKind;
    use tutti_plugin_scan::DescribeError;

    write_result(
        sentinel,
        &Err(DescribeError {
            kind: FailureKind::Incompatible,
            message: Some("this probe was built with no plugin format".into()),
        }),
    )?;
    sentinel.mark_unloading().map_err(|_| NOT_DELIVERED)
}

/// Writes the result; a child that cannot say what it found records that its result was lost and not that the
/// plugin crashed.
fn write_result(
    sentinel: &Sentinel,
    described: &Result<tutti_plugin_db::Contents, tutti_plugin_scan::DescribeError>,
) -> Result<(), u8> {
    sentinel.write_result(described).map_err(|_| {
        let _ = sentinel.phase_writer().mark_abandoned();
        NOT_DELIVERED
    })
}
