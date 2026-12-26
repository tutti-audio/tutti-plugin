//! A plugin's run loop: [`RunLoop`], its timers and file descriptors, driven by the app.

use std::fmt;

use web_time::Instant;

use crate::format::{Loaded, each_format};
use crate::{Controller, Plugin};

/// The descriptors of a run loop, which only unix has.
#[cfg(unix)]
mod os {
    use std::os::fd::RawFd;

    use super::RunLoop;

    bitflags::bitflags! {
        /// What can happen to a file descriptor.
        ///
        /// A *file descriptor* is Unix's number for an open file, pipe or socket. More than one
        /// thing can have happened to one at once:
        ///
        /// ```
        /// use tutti_plugin_host::FdEvents;
        ///
        /// let both = FdEvents::READ | FdEvents::ERROR;
        /// assert!(both.contains(FdEvents::READ));
        /// assert!(!both.contains(FdEvents::WRITE));
        /// ```
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        pub struct FdEvents: u32 {
            /// The descriptor is readable.
            const READ = 1;
            /// The descriptor is writable.
            const WRITE = 1 << 1;
            /// The descriptor has an error.
            const ERROR = 1 << 2;
        }
    }

    /// What a format does for a [`RunLoop`]'s descriptors.
    pub(crate) trait Descriptors {
        /// Each descriptor once.
        fn fds(&mut self) -> Vec<(RawFd, FdEvents)>;

        /// `events` is not empty. Nothing is called for a descriptor the plugin has not registered.
        fn fd_ready(&mut self, fd: RawFd, events: FdEvents);
    }

    impl RunLoop<'_> {
        /// Returns the file descriptors the plugin wants you to wait on, and what it wants to know
        /// about each.
        #[must_use]
        pub fn fds(&mut self) -> Vec<(RawFd, FdEvents)> {
            self.binding.fds()
        }

        /// Tells the plugin that a file descriptor is ready.
        ///
        /// This does nothing if `events` is empty or the plugin no longer watches `fd`, so an
        /// outdated list does no harm. VST 3 plugins are told only about [`FdEvents::READ`] and
        /// [`FdEvents::ERROR`].
        ///
        /// See [`RunLoop`] for an example.
        pub fn fd_ready(&mut self, fd: RawFd, events: FdEvents) {
            if !events.is_empty() {
                self.binding.fd_ready(fd, events);
            }
        }
    }
}

#[cfg(not(unix))]
mod os {
    /// There are no descriptors here, and nothing for a format to do.
    pub(crate) trait Descriptors {}

    impl<T> Descriptors for T {}
}

pub(crate) use os::Descriptors;
#[cfg(unix)]
pub use os::FdEvents;

/// What a format does for a [`RunLoop`].
pub(crate) trait RunLoopBinding: Descriptors {
    fn deadline(&mut self) -> Option<Instant>;

    fn poll(&mut self, now: Instant);
}

/// A plugin's timers and file descriptors, which your app has to serve from its main loop.
///
/// Plugins do not run a loop of their own, and this crate starts no thread and waits on nothing for
/// them. They ask the host to call them after some time, or when
/// a file is ready to read. On Linux most plugins draw their window this way, so an
/// [`Editor`](crate::Editor) stays blank if you do not serve the run loop.
///
/// In each round of your main loop:
///
/// 1. Wait until [`deadline`](Self::deadline), or until one of the files in [`fds`](Self::fds) is
///    ready.
/// 2. Call [`poll`](Self::poll) to run the timers, and [`fd_ready`](Self::fd_ready) for each file
///    that is ready.
/// 3. Take the plugin's notices, since any call into the plugin can cause some.
///
/// # Examples
///
/// ```
/// # #[cfg(unix)]
/// # mod example {
/// use std::os::fd::RawFd;
///
/// use tutti_plugin_host::web_time::Instant;
/// use tutti_plugin_host::{Controller, FdEvents};
///
/// /// Your app's own way to wait, such as `poll` or an event loop. It returns the files that are ready.
/// type Wait = fn(files: &[(RawFd, FdEvents)], until: Option<Instant>) -> Vec<(RawFd, FdEvents)>;
///
/// fn main_loop(controller: &mut Controller, wait: Wait, mut running: impl FnMut() -> bool) {
///     while running() {
///         // Ask again each time, because the plugin can add and remove timers and files.
///         let mut run_loop = controller.run_loop();
///         let (files, until) = (run_loop.fds(), run_loop.deadline());
///         let ready = wait(&files, until);
///
///         let mut run_loop = controller.run_loop();
///         for (fd, events) in ready {
///             run_loop.fd_ready(fd, events);
///         }
///         run_loop.poll(Instant::now());
///
///         for notice in controller.take_notices() {
///             // React to the notice.
///             # let _ = notice;
///         }
///     }
/// }
/// # }
/// ```
///
/// # Details
///
/// - If you register the timers and files with another event loop, read them again when you get
///   [`Notice::RunLoopChanged`](crate::Notice::RunLoopChanged).
/// - The files belong to the plugin, which may close them at any time. Only wait on them, and read
///   the list again after each call into the plugin.
/// - CLAP plugins can have timers on every platform and files on Unix. VST 3 plugins have both on
///   Linux only; elsewhere their run loop is empty, as an Audio Unit's always is.
pub struct RunLoop<'a> {
    binding: &'a mut dyn RunLoopBinding,
}

impl fmt::Debug for RunLoop<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunLoop").finish_non_exhaustive()
    }
}

impl RunLoop<'_> {
    /// Returns when the next timer is due, or `None` if there is no timer.
    #[must_use]
    pub fn deadline(&mut self) -> Option<Instant> {
        self.binding.deadline()
    }

    /// Runs every timer that is due at `now`.
    ///
    /// Each timer runs at most once per call, even if it is late by several periods. It is next due
    /// one period after `now`.
    ///
    /// See [`RunLoop`] for an example.
    pub fn poll(&mut self, now: Instant) {
        self.binding.poll(now);
    }
}

impl Plugin {
    /// Returns the plugin's timers and file descriptors, for your main loop to serve.
    pub fn run_loop(&mut self) -> RunLoop<'_> {
        each_format!(&mut self.loaded, Loaded(plugin) => RunLoop { binding: plugin })
    }
}

impl Controller {
    /// Returns the plugin's timers and file descriptors, like [`Plugin::run_loop`].
    pub fn run_loop(&mut self) -> RunLoop<'_> {
        RunLoop {
            binding: self.binding.run_loop(),
        }
    }
}
