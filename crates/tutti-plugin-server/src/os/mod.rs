//! What differs between the operating systems, and so all of the crate's `unsafe`: the main thread's wait and its wake,
//! the descriptors of a plugin's run loop, and real-time priority.
//!
//! Each system's file has the same items:
//!
//! - `MainLoop::new` gives the wait of the thread that calls it, which is the plugins' main thread, and its [`Waker`].
//!   `MainLoop::wait` returns when its `until` has passed, a [`Waker`] was used since the last return, a descriptor it
//!   was given is ready or the OS brought the thread something to do, and it does that before it returns. It may return
//!   early.
//! - `Waker::wake`, from any thread: it allocates, locks and waits for nothing, and a wake before the wait is not lost.
//! - `Descriptor`, one file descriptor of a plugin's run loop with its events; `watch` lists a run loop's, and `tell`
//!   tells it of the ready ones. Windows has none.
//! - `realtime` gives the calling thread real-time priority.

#[cfg(all(unix, not(target_os = "macos")))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) use linux::MainLoop;
#[cfg(target_os = "macos")]
pub(crate) use macos::MainLoop;
#[cfg(unix)]
pub(crate) use unix::{Descriptor, Waker, realtime, tell, watch};
#[cfg(windows)]
pub(crate) use windows::{Descriptor, MainLoop, Waker, realtime, tell, watch};

/// What a wait brought.
pub(crate) struct Woken<K> {
    /// The descriptors that are ready, of those waited for, each with the events that happened.
    pub(crate) ready: Vec<(K, Descriptor)>,
    /// The OS may have called into a plugin during the wait: a window message, a run loop's timer.
    pub(crate) called: bool,
}

#[cfg(test)]
mod tests;
