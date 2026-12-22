//! A plugin's run loop: [`RunLoop`], its timers and file descriptors, driven by the app.

use std::fmt;
#[cfg(unix)]
use std::os::fd::RawFd;

use web_time::Instant;

use crate::{Controller, Plugin};

#[cfg(unix)]
bitflags::bitflags! {
    /// The events of a file descriptor: the ones a plugin wants, and the ones that happened.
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

/// What a format does for a [`RunLoop`].
pub(crate) trait RunLoopBinding {
    fn deadline(&mut self) -> Option<Instant>;

    fn poll(&mut self, now: Instant);

    /// Each descriptor once.
    #[cfg(unix)]
    fn fds(&mut self) -> Vec<(RawFd, FdEvents)>;

    /// `events` is not empty. Nothing is called for a descriptor the plugin has not registered.
    #[cfg(unix)]
    fn fd_ready(&mut self, fd: RawFd, events: FdEvents);
}

/// The timers and file descriptors a plugin registered, which the app serves from its main loop.
///
/// The layer starts no thread, waits on nothing and keeps no time of its own: the app waits until
/// [`deadline`](Self::deadline) or until one of the descriptors of [`fds`](Self::fds) is ready, then calls
/// [`poll`](Self::poll) with the time it is now, or [`fd_ready`](Self::fd_ready). Every plugin has a run loop, empty
/// while it has registered nothing, inactive or active; blocks may run on the audio thread meanwhile. On Linux most
/// plugins draw their [`Editor`](crate::Editor) from it.
///
/// What a plugin registers changes while the app calls it, these calls among them. An app that reads the deadline and
/// the descriptors before each wait needs nothing more; one that registers them with an event loop of its own reads
/// them again at [`Notice::RunLoopChanged`](tutti_plugin_types::Notice::RunLoopChanged). Either takes the notices after
/// it serves the loop.
///
/// A CLAP plugin registers timers on every platform and descriptors on unix. A VST 3 plugin registers either on Linux
/// alone, the only platform whose SDK has a run loop, so elsewhere its run loop is empty. What a VST 3 editor's view
/// registered ends with the editor.
///
/// A descriptor is the plugin's, which may close it at any call: the app only watches it, and reads the list again
/// after each call into the plugin.
///
/// # An app's main loop
///
/// ```
/// # #[cfg(unix)]
/// # mod example {
/// use std::os::fd::RawFd;
///
/// use tutti_plugin_host::web_time::Instant;
/// use tutti_plugin_host::{Controller, FdEvents};
///
/// /// The app's wait: it returns when `until` has passed, a descriptor of `watch` is ready (those are returned), a
/// /// window event arrived or the host's wake ran.
/// type Wait = fn(watch: &[(RawFd, FdEvents)], until: Option<Instant>) -> Vec<(RawFd, FdEvents)>;
///
/// fn main_loop(controller: &mut Controller, wait: Wait, mut running: impl FnMut() -> bool) {
///     while running() {
///         // Read both before each wait: the last calls may have changed them.
///         let mut run_loop = controller.run_loop();
///         let (watch, until) = (run_loop.fds(), run_loop.deadline());
///         let ready = wait(&watch, until);
///
///         let mut run_loop = controller.run_loop();
///         for (fd, events) in ready {
///             run_loop.fd_ready(fd, events);
///         }
///         // Calls the timers that are due, and no other.
///         run_loop.poll(Instant::now());
///
///         for notice in controller.take_notices() {
///             // ... act on it
///             # let _ = notice;
///         }
///     }
/// }
/// # }
/// ```
pub struct RunLoop<'a> {
    binding: &'a mut dyn RunLoopBinding,
}

impl fmt::Debug for RunLoop<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunLoop").finish_non_exhaustive()
    }
}

impl RunLoop<'_> {
    /// When the earliest timer is due; `None` when the plugin has no timer.
    #[must_use]
    pub fn deadline(&mut self) -> Option<Instant> {
        self.binding.deadline()
    }

    /// Calls every timer due at `now`, once each however many of its periods have passed; it is next due one period
    /// after `now`. A timer that a call of this pass unregistered is not called.
    pub fn poll(&mut self, now: Instant) {
        self.binding.poll(now);
    }

    /// The descriptors the plugin wants watched, each once, with the events it wants of each. A VST 3 plugin's are
    /// all [`FdEvents::READ`]: its interface has no other.
    #[cfg(unix)]
    #[must_use]
    pub fn fds(&mut self) -> Vec<(RawFd, FdEvents)> {
        self.binding.fds()
    }

    /// Tells the plugin that `events` happened on `fd`. Nothing is called for empty `events` or a descriptor the
    /// plugin does not have now, so a list read before the last call does no harm. A VST 3 plugin hears of
    /// [`FdEvents::READ`] and [`FdEvents::ERROR`], which a read finds, and not of [`FdEvents::WRITE`] alone.
    #[cfg(unix)]
    pub fn fd_ready(&mut self, fd: RawFd, events: FdEvents) {
        if !events.is_empty() {
            self.binding.fd_ready(fd, events);
        }
    }
}

impl Plugin {
    /// The plugin's timers and file descriptors, for the app to serve.
    pub fn run_loop(&mut self) -> RunLoop<'_> {
        match self {
            #[cfg(feature = "clap")]
            Plugin::Clap(plugin) => RunLoop { binding: plugin },
            #[cfg(feature = "vst3")]
            Plugin::Vst3(plugin) => RunLoop { binding: plugin },
        }
    }
}

impl Controller {
    /// The run loop of the active plugin, as [`Plugin::run_loop`].
    pub fn run_loop(&mut self) -> RunLoop<'_> {
        RunLoop {
            binding: self.binding.run_loop(),
        }
    }
}
