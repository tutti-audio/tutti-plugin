use std::fmt;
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

    /// Whether the child has been given back. It never blocks.
    pub fn try_wait(&mut self) -> bool {
        match self.child.try_wait() {
            Ok(None) => false,
            // Given back, or no longer ours to ask: either way there is nothing to wait for.
            Ok(Some(_)) | Err(_) => {
                self.join();
                true
            }
        }
    }

    /// Blocks until the OS has given the child back: as long as that takes.
    pub fn wait(mut self) {
        let _ = self.child.wait();
        self.join();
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
