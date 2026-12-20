use std::fmt;
use std::io;
use std::process::ExitStatus;
use std::sync::Arc;
use std::thread::JoinHandle;

use shared_child::SharedChild;

/// A killed child the OS has not given back within [`Limits::kill_timeout`](crate::Limits::kill_timeout): a process stuck in
/// uninterruptible I/O, say, on a network mount that hung.
///
/// The child's waiter thread stays with it. The app may [`try_wait`](ChildHandle::try_wait) or [`wait`](ChildHandle::wait)
/// for the OS to give the child back, or drop the `ChildHandle`: the waiter thread is then detached and ends by itself
/// when the OS releases the child. The child is alive until then, not a zombie, and the detached thread is the cost
/// of each child given up on; a `Probes` that meets many such children keeps many such threads.
pub struct ChildHandle {
    child: Arc<SharedChild>,
    waiter: Option<JoinHandle<()>>,
}

impl ChildHandle {
    pub(crate) fn new(child: Arc<SharedChild>, waiter: JoinHandle<()>) -> ChildHandle {
        ChildHandle {
            child,
            waiter: Some(waiter),
        }
    }

    /// As [`std::process::Child::try_wait`]: `Ok(Some(status))` once the OS has given the child back, `Ok(None)` while
    /// it has not. It never blocks. After `Some` or an `Err` the waiter thread is joined, so there is nothing left to wait for.
    ///
    /// # Errors
    ///
    /// The OS refuses to report the child's status (it is no longer ours to ask about).
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let result = self.child.try_wait();
        if !matches!(result, Ok(None)) {
            self.join();
        }
        result
    }

    /// As [`std::process::Child::wait`]: blocks until the OS has given the child back, as long as that takes, and
    /// returns its status.
    ///
    /// # Errors
    ///
    /// The OS refuses to report the child's status.
    pub fn wait(mut self) -> io::Result<ExitStatus> {
        let result = self.child.wait();
        self.join();
        result
    }

    fn join(&mut self) {
        if let Some(waiter) = self.waiter.take() {
            // The waiter has no panic to report: its one act is to wait and send.
            let _ = waiter.join();
        }
    }
}

impl fmt::Debug for ChildHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChildHandle")
            .field("child", &self.child.id())
            .finish_non_exhaustive()
    }
}
