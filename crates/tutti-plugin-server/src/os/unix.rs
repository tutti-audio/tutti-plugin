//! What Linux and macOS share: the wake's descriptor, a plugin's descriptors and real-time priority.

mod priority;

use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::fd::RawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tutti_plugin_host::{FdEvents, RunLoop};

pub(crate) use priority::realtime;

/// The wake's descriptor, which the wakers write and the waiter reads. Both ends are non-blocking.
struct Channel {
    /// A write is on its way or unread, so another one would add nothing.
    pending: AtomicBool,
    writer: File,
}

/// Ends the main loop's wait.
#[derive(Clone)]
pub(crate) struct Waker(Arc<Channel>);

impl Waker {
    pub(crate) fn wake(&self) {
        // The swap releases what the caller left to be found, for `Wakes::clear` to acquire, also when this wake writes
        // nothing.
        if !self.0.pending.swap(true, Ordering::AcqRel) {
            // It cannot be full: one write at most is unread, and one more for a clear between the swap and here.
            let _ = (&self.0.writer).write(&1u64.to_ne_bytes());
        }
    }
}

/// The waiter's end of the wake.
pub(super) struct Wakes {
    pub(super) reader: File,
    channel: Arc<Channel>,
}

impl Wakes {
    /// Over a descriptor that takes writes of 8 bytes, an eventfd or a pipe.
    pub(super) fn new(reader: File, writer: File) -> (Wakes, Waker) {
        let channel = Arc::new(Channel {
            pending: AtomicBool::new(false),
            writer,
        });
        let waker = Waker(Arc::clone(&channel));
        (Wakes { reader, channel }, waker)
    }

    /// Takes the wake, once the descriptor is readable. What the wakers left is to be looked at after this.
    pub(super) fn clear(&self) {
        // Read first: a wake that writes after the flag is cleared then stays to be read.
        let mut bytes = [0; 64];
        let _: io::Result<usize> = (&self.reader).read(&mut bytes);
        self.channel.pending.swap(false, Ordering::AcqRel);
    }
}

/// A descriptor a plugin registered, with the events it wants, or the ones that happened.
#[derive(Clone, Copy)]
pub(crate) struct Descriptor {
    pub(super) fd: RawFd,
    pub(super) events: FdEvents,
}

/// Adds `run_loop`'s descriptors to `watch`, each under `key`.
pub(crate) fn watch<K: Copy>(run_loop: &mut RunLoop<'_>, key: K, watch: &mut Vec<(K, Descriptor)>) {
    let listed = run_loop.fds().into_iter();
    watch.extend(listed.map(|(fd, events)| (key, Descriptor { fd, events })));
}

/// Tells `run_loop` of what is ready under `key`; true when there was any.
pub(crate) fn tell<K: PartialEq>(
    run_loop: &mut RunLoop<'_>,
    key: &K,
    ready: &[(K, Descriptor)],
) -> bool {
    let mut told = false;
    for (_, d) in ready.iter().filter(|(other, _)| other == key) {
        run_loop.fd_ready(d.fd, d.events);
        told = true;
    }
    told
}

pub(crate) fn exit_now(code: i32) -> ! {
    // SAFETY: `_exit` takes no pointer and may be called at any time.
    unsafe { libc::_exit(code) }
}

#[cfg(test)]
mod tests;
