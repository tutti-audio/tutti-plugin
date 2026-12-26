//! The main loop over `poll`: the wake's eventfd and every descriptor the plugins registered.

use std::ffi::{c_int, c_void};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd as _, RawFd};

use rustix::event::{EventfdFlags, eventfd};
use tutti_plugin_host::FdEvents;
use tutti_plugin_host::web_time::Instant;

use crate::os::unix::{Descriptor, Waker, Wakes};
use crate::os::{Served, Woken};

mod priority;
mod window;

pub(crate) use priority::realtime;
pub(crate) use window::{Window, Windows};

/// Linux wants nothing around a pass.
pub(crate) fn pool<R>(pass: impl FnOnce() -> R) -> R {
    pass()
}

pub(crate) struct MainLoop {
    wakes: Wakes,
}

impl MainLoop {
    /// Also keeps the process alive when a plugin makes an X11 error, as the toolkit of a host's
    /// own windows does: see [`ignore_x_errors`].
    pub(crate) fn new() -> io::Result<(MainLoop, Waker)> {
        ignore_x_errors();
        let event = File::from(eventfd(0, EventfdFlags::NONBLOCK | EventfdFlags::CLOEXEC)?);
        let (wakes, waker) = Wakes::new(event.try_clone()?, event);
        Ok((MainLoop { wakes }, waker))
    }

    pub(crate) fn wait<K: Copy>(
        &mut self,
        until: Option<Instant>,
        watch: &[(K, Descriptor)],
        _: &mut dyn Served,
    ) -> Woken<K> {
        let mut fds = Vec::with_capacity(1 + watch.len());
        fds.push(entry(self.wakes.reader.as_raw_fd(), libc::POLLIN));
        fds.extend(watch.iter().map(|&(_, d)| {
            // A descriptor the plugin has closed and not unregistered is left out, as a negative one: `poll` would
            // answer for it at once, every time.
            let fd = if is_open(d.fd) { d.fd } else { -1 };
            entry(fd, asked(d.events))
        }));
        let timeout = until.map_or(-1, |until| {
            let left = until.saturating_duration_since(Instant::now());
            // Rounded up, so that a timer is due when the wait ends.
            c_int::try_from(left.as_nanos().div_ceil(1_000_000)).unwrap_or(c_int::MAX)
        });
        // SAFETY: `fds` is a slice of `fds.len()` entries that `poll` reads and writes the `revents` of. A failure,
        // a signal among them, leaves them 0, and the caller waits again.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if fds[0].revents != 0 {
            self.wakes.clear();
        }
        let ready = watch
            .iter()
            .zip(&fds[1..])
            .filter_map(|(&(key, d), polled)| {
                let events = happened(polled.revents);
                (!events.is_empty()).then_some((key, Descriptor { fd: d.fd, events }))
            });
        Woken {
            ready: ready.collect(),
            called: false,
        }
    }
}

/// Has Xlib ignore the errors the X server answers with. Its own handler ends the process, and
/// JUCE's plugins, which make some for every window, leave the handler to the host: GTK and Qt each
/// set one.
///
/// Xlib has one handler for the process, whose plugins load the same `libX11.so.6` later. Without
/// that library no plugin uses it.
fn ignore_x_errors() {
    type Handler = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
    unsafe extern "C" fn ignore(_display: *mut c_void, _error: *mut c_void) -> c_int {
        0
    }
    // SAFETY: the name is a C string. The library runs no code of a plugin's, and is never unloaded, so that the
    // handler stays.
    let xlib = unsafe { libc::dlopen(c"libX11.so.6".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if xlib.is_null() {
        return;
    }
    // SAFETY: a loaded library and a C string.
    let set = unsafe { libc::dlsym(xlib, c"XSetErrorHandler".as_ptr()) };
    if set.is_null() {
        return;
    }
    // SAFETY: `Xlib.h` declares `XErrorHandler XSetErrorHandler(XErrorHandler)`, an `XErrorHandler` being
    // `int (*)(Display *, XErrorEvent *)`, and a nullable function pointer is an `Option`.
    let set = unsafe {
        std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Option<Handler>) -> Option<Handler>>(
            set,
        )
    };
    // SAFETY: the handler reads nothing it is given, so any thread may call it.
    unsafe { set(Some(ignore)) };
}

fn entry(fd: RawFd, events: libc::c_short) -> libc::pollfd {
    libc::pollfd {
        fd,
        events,
        revents: 0,
    }
}

fn is_open(fd: RawFd) -> bool {
    // SAFETY: `F_GETFD` only reads the descriptor's flags, and fails for a number that is none.
    unsafe { libc::fcntl(fd, libc::F_GETFD) != -1 }
}

/// What `poll` is asked for. It reports errors and a hang-up unasked.
fn asked(events: FdEvents) -> libc::c_short {
    let mut asked = 0;
    if events.contains(FdEvents::READ) {
        asked |= libc::POLLIN;
    }
    if events.contains(FdEvents::WRITE) {
        asked |= libc::POLLOUT;
    }
    asked
}

fn happened(revents: libc::c_short) -> FdEvents {
    let mut events = FdEvents::empty();
    events.set(FdEvents::READ, revents & libc::POLLIN != 0);
    events.set(FdEvents::WRITE, revents & libc::POLLOUT != 0);
    events.set(
        FdEvents::ERROR,
        revents & (libc::POLLERR | libc::POLLHUP) != 0,
    );
    events
}
