//! The child process: describes one plugin file for its parent, or lists the presets of one plugin.
//!
//! `<program> --tutti-plugin-scan --dir <sentinel dir> --id <attempt id>`: everything else is the
//! attempt in `<id>.input`. The steps are a straight line, and the tests cover each but the Windows
//! dialog settings:
//!
//! 1. On Windows, switch off the crash dialogs and error boxes. Other systems have none to switch
//!    off for a process with no window; on macOS a crash is written to the crash reports and shown
//!    to nobody.
//! 2. Keep a private duplicate of standard input, whose other end the parent holds: a plugin that
//!    closes descriptor 0 cannot make the watcher read an end of file.
//! 3. Read the attempt, take its lock and start two threads that end the process by `abort` (which
//!    runs no destructor and takes no loader lock): one when the parent's end of the pipe closes,
//!    the other when twice the attempt's limit and five seconds have passed (the backstop for a
//!    parent that is stopped). Each records why.
//! 4. Mark the phase `loading`: the last act before plugin code runs. A failure before this leaves
//!    no phase, so the parent blames nobody.
//! 5. Do the task, write the result, mark `unloading` and only then unload the module. A plugin
//!    that hangs or crashes there has delivered already. A VST 3 file's result is written twice:
//!    the plugins, and then the plugins with the ones they replace, which takes more plugin code to
//!    read.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use serde::Serialize;
use tutti_plugin_db::AttemptId;
use tutti_rt_main_thread::MainThreadMarker;

use crate::{
    Attempt, DescribeError, PhaseWriter, Sentinel, SentinelDir, Task, describe, list_presets,
};

/// The setup failed before plugin code could run.
const SETUP_FAILED: u8 = 2;
/// Plugin code ran and its result could not be delivered.
const NOT_DELIVERED: u8 = 3;

/// The room the backstop adds to twice the attempt's limit.
const BACKSTOP_SLACK: Duration = Duration::from_secs(5);

/// The first argument of a program the scanner starts as its child.
pub(crate) const CHILD_FLAG: &str = "--tutti-plugin-scan";

/// Returns whether a [`Scanner`](crate::Scanner) started this process to run plugin code. If it
/// did, call [`run_child`] and end the process with its code.
pub fn started_as_child() -> bool {
    std::env::args_os()
        .nth(1)
        .is_some_and(|first| first == CHILD_FLAG)
}

/// Does the one task this process was started for, to say what is in a plugin file or to list a
/// plugin's presets, tells the scanner the answer, and returns the code the process is to exit
/// with.
///
/// Call it on the main thread, before anything else, in a process that was
/// [started as a child](started_as_child).
///
/// The code is 0 when the scanner got an answer, 2 when this process could not be set up and 3 when
/// the answer could not be delivered. Neither of the last two is blamed on the plugin.
pub fn run_child() -> u8 {
    match child() {
        Ok(()) => 0,
        Err(code) => code,
    }
}

fn child() -> Result<(), u8> {
    let main_thread = MainThreadMarker::new().ok_or(SETUP_FAILED)?;
    tutti_plugin_child::suppress_error_ui();
    let parent = private_stdin().map_err(|_| SETUP_FAILED)?;
    let (dir, id) = parse(std::env::args_os().skip(2)).ok_or(SETUP_FAILED)?;
    let dir = SentinelDir::open(dir).map_err(|_| SETUP_FAILED)?;
    let attempt = dir.read_attempt(id).map_err(|_| SETUP_FAILED)?;
    let sentinel = dir.lock(&attempt).map_err(|_| SETUP_FAILED)?;
    // The watchers start before `loading` is marked: a thread that cannot start is a setup failure, not a crash.
    watch_parent(parent, sentinel.phase_writer()).map_err(|_| SETUP_FAILED)?;
    backstop(&attempt, sentinel.phase_writer()).map_err(|_| SETUP_FAILED)?;
    // The last act before plugin code runs.
    sentinel.mark_loading().map_err(|_| SETUP_FAILED)?;

    deliver(main_thread, &attempt, &sentinel)
}

/// Does what the attempt asks for: describes a file, or lists presets. It delivers the result and
/// only then unloads the module.
fn deliver(
    main_thread: MainThreadMarker,
    attempt: &Attempt,
    sentinel: &Sentinel,
) -> Result<(), u8> {
    match &attempt.task {
        Task::Describe(file) => {
            let mut described = describe(file, main_thread);
            write_result(sentinel, described.result())?;
            if described.read_replaced(main_thread) {
                write_result(sentinel, described.result())?;
            }
            sentinel.mark_unloading().map_err(|_| NOT_DELIVERED)?;
            described.unload(main_thread);
        }
        Task::ListPresets(crawl) => {
            let listed = list_presets(crawl, main_thread);
            write_result(sentinel, listed.result())?;
            sentinel.mark_unloading().map_err(|_| NOT_DELIVERED)?;
            listed.unload(main_thread);
        }
    }
    Ok(())
}

/// A duplicate of standard input that nothing else can close.
fn private_stdin() -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        Ok(File::from(io::stdin().as_fd().try_clone_to_owned()?))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        Ok(File::from(io::stdin().as_handle().try_clone_to_owned()?))
    }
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

/// Ends the process, recording why, when the parent's end of the pipe closes: the parent is gone. A
/// read that fails for any reason but an interruption counts as the pipe's end: a plugin that makes
/// descriptor 0 non-blocking (the private duplicate shares its file description) ends its own
/// process this way, unblamed and unlisted. `abort` runs no atexit handler and no static
/// destructor, and so takes no loader lock that a plugin hung in a static initialiser holds.
fn watch_parent(mut parent: File, phases: PhaseWriter) -> io::Result<()> {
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

/// Ends the process, recording why, when twice the attempt's limit and a slack have passed: the
/// backstop for a parent that is stopped or whose clock does not count a suspend.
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

/// Writes the result; a child that cannot say what it found records that its result was lost and
/// not that the plugin crashed.
fn write_result<T: Serialize>(
    sentinel: &Sentinel,
    described: &Result<T, DescribeError>,
) -> Result<(), u8> {
    sentinel.write_result(described).map_err(|_| {
        let _ = sentinel.phase_writer().mark_abandoned();
        NOT_DELIVERED
    })
}
