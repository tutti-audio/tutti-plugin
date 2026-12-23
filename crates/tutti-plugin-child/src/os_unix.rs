//! A process group, ended with `killpg`.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus};
use std::sync::{Mutex, PoisonError};

use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

#[derive(Debug)]
pub(crate) struct Group {
    /// The child's process id, which is its group's.
    id: Pid,
    /// Whether the child has been reaped: from then on its id may name another process, and is not signalled.
    reaped: Mutex<bool>,
}

impl Group {
    pub(crate) fn spawn(command: &mut Command) -> io::Result<(Child, Group)> {
        let child = command.process_group(0).spawn()?;
        let group = Group {
            id: Pid::from_child(&child),
            reaped: Mutex::new(false),
        };
        Ok((child, group))
    }

    pub(crate) fn kill(&self) {
        let reaped = self.reaped.lock().unwrap_or_else(PoisonError::into_inner);
        if !*reaped {
            // Fails only when nothing of the group is left to signal.
            let _ = kill_process_group(self.id, Signal::KILL);
        }
    }

    pub(crate) fn allow_foreground(&self) {}

    pub(crate) fn wait(&self, child: &mut Child) -> io::Result<ExitStatus> {
        // Waits for the exit and leaves the child unreaped, so that its id still names its group below.
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
        let exited = loop {
            match waitid(WaitId::Pid(self.id), options) {
                Err(Errno::INTR) => {}
                other => break other.is_ok(),
            }
        };
        if exited {
            self.kill();
        }
        let status = child.wait();
        *self.reaped.lock().unwrap_or_else(PoisonError::into_inner) = true;
        status
    }
}

pub(crate) fn suppress_error_ui() {}

#[expect(unsafe_code, reason = "`_exit` has no safe form")]
pub(crate) fn exit_now(code: i32) -> ! {
    // SAFETY: `_exit` takes no pointer and may be called at any time.
    unsafe { libc::_exit(code) }
}
