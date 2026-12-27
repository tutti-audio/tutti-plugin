//! A process group, ended with `killpg`.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, ExitStatus};

use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use tutti_rt_lock::Mutex;

pub(crate) struct Leader(Child);

impl Leader {
    pub(crate) fn child(&self) -> &Child {
        &self.0
    }

    pub(crate) fn id(&self) -> u32 {
        self.0.id()
    }

    pub(crate) fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.0.stdin.take()
    }
}

pub(crate) struct Group {
    /// The leader's process id, which is its group's.
    id: Pid,
    /// Whether the leader has been reaped: from then on its id may name another process, and is not
    /// signalled.
    reaped: Mutex<bool>,
}

impl Group {
    pub(crate) fn spawn(mut command: Command) -> io::Result<(Leader, Group)> {
        let child = command.process_group(0).spawn()?;
        let group = Group {
            id: Pid::from_child(&child),
            // Initialized here, as macOS allocates a lock at its first use and `kill` must not.
            reaped: Mutex::new_initialized(false),
        };
        Ok((Leader(child), group))
    }

    /// Never waits: the lock is only ever held to do this, or to say that there is nothing left to.
    pub(crate) fn kill(&self) {
        let Some(reaped) = self.reaped.try_lock() else {
            return;
        };
        if !*reaped {
            // Fails only when nothing of the group is left to signal.
            let _ = kill_process_group(self.id, Signal::KILL);
        }
    }

    pub(crate) fn wait(&self, leader: &mut Leader) -> io::Result<ExitStatus> {
        // Waits for the exit and leaves the leader unreaped, so that its id still names its group below.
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
        let status = leader.0.wait();
        *self.reaped.lock() = true;
        status
    }
}
