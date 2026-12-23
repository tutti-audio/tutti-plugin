//! What a child process that runs plugins needs from the OS.
//!
//! A plugin can crash, hang and start processes of its own, so its host runs it in a child and keeps the means to end
//! all of it.
//!
//! - For the parent: [`Group`], a child in a process group (unix) or a job object (Windows) of its own, which may be
//!   given the foreground (Windows), and [`executable_beside`], which finds the child's executable.
//! - For the child: [`suppress_error_ui`], so that a crash ends the process instead of waiting for a click, and
//!   [`exit_now`], which ends it whatever its threads are doing.
//!
//! Every `unsafe` block of the crate is in its private `os` module.

#![deny(unsafe_code)]

#[cfg_attr(unix, path = "os_unix.rs")]
#[cfg_attr(windows, path = "os_windows.rs")]
mod os;

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};

/// A child and what it starts.
///
/// [`kill`](Group::kill) and [`wait`](Group::wait) may run at the same time on two threads.
///
/// On Windows the job ends its processes when the `Group` is dropped, also when that is because the parent's process
/// ended. A process the child starts before [`spawn`](Group::spawn) has returned is not in the job, so a child that
/// must not leave one behind waits for a word from its parent before it starts anything. On unix a drop does nothing.
#[derive(Debug)]
pub struct Group(os::Group);

impl Group {
    /// Spawns `command`'s child in a group of its own. It is not in the parent's group, so a Ctrl-C in the parent's
    /// terminal does not reach it. On Windows it opens no console.
    ///
    /// # Errors
    ///
    /// As [`Command::spawn`], and when the system refuses the job object (Windows): the child is killed then.
    pub fn spawn(command: &mut Command) -> io::Result<(Child, Group)> {
        os::Group::spawn(command).map(|(child, group)| (child, Group(group)))
    }

    /// Kills the child and what it started, without waiting for them to end. Once [`wait`](Group::wait) has returned
    /// there is nothing left, and this does nothing.
    pub fn kill(&self) {
        self.0.kill();
    }

    /// Lets the child put a window of its own in front, when this process may: on Windows the foreground process, as
    /// it is while its user acts on it, hands that to one other process until the user's next input
    /// (`AllowSetForegroundWindow`). A refusal is not reported. Other systems have no such permission to give, and this
    /// does nothing there.
    pub fn allow_foreground(&self) {
        self.0.allow_foreground();
    }

    /// Blocks until `child`, the one [`spawn`](Group::spawn) returned, has exited, kills what it left behind and gives
    /// its status.
    ///
    /// # Errors
    ///
    /// The OS refuses to report the child's status.
    pub fn wait(&self, child: &mut Child) -> io::Result<ExitStatus> {
        self.0.wait(child)
    }
}

/// The executable called `name` (with the OS's executable suffix) in the folder of `exe`.
///
/// It looks nowhere else, never on `PATH` and never in an environment variable: running a binary a stranger put on
/// `PATH` to open plugins is the one search a host should not make.
///
/// # Errors
///
/// There is no file by that name beside `exe` ([`io::ErrorKind::NotFound`]).
pub fn executable_beside(exe: &Path, name: &str) -> io::Result<PathBuf> {
    let path = exe.with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    if path.is_file() {
        Ok(path)
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no {} beside {}", path.display(), exe.display()),
        ))
    }
}

/// Switches off, for this process, the dialogs a crash or a failed load opens, so that a process that dies does not
/// wait for a click: no critical-error box, no fault box, no open-file box, and no Windows Error Reporting window.
///
/// Other systems have nothing to switch off for a process with no window and no terminal. On macOS a crashing child
/// makes ReportCrash write a report to the user's crash-report folder; it shows no dialog for a process that is not
/// an app with windows, and there is no per-process setting that suppresses even the report.
pub fn suppress_error_ui() {
    os::suppress_error_ui();
}

/// Ends this process with `code`: no destructor, no exit handler and no loader lock, so a plugin that hangs on one of
/// them cannot keep the process alive.
pub fn exit_now(code: i32) -> ! {
    os::exit_now(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_executable_is_found_beside_the_given_one_and_nowhere_else() {
        let folder = tempfile::tempdir().unwrap();
        let exe = folder.path().join("app");
        assert_eq!(
            executable_beside(&exe, "helper").unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let helper = folder
            .path()
            .join(format!("helper{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&helper, b"").unwrap();
        assert_eq!(executable_beside(&exe, "helper").unwrap(), helper);
    }
}
