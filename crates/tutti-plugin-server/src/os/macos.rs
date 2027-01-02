//! The main loop over the thread's `CFRunLoop`, so that a plugin's own run-loop sources and timers
//! and, on the main thread, the main dispatch queue run while the server waits.
//!
//! The descriptors, the plugins' and the wake's, are in one kqueue, which the run loop watches
//! through a `CFFileDescriptor`: Apple's way of putting a kqueue on a run loop. The wake is a write
//! to a pipe in it rather than `CFRunLoopWakeUp`, which takes the run loop's lock and is so not for
//! an audio thread.

use std::cell::Cell;
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd};
use std::ptr;

use core_foundation_sys::base::{CFRelease, kCFAllocatorDefault};
use core_foundation_sys::filedescriptor::{
    CFFileDescriptorCreate, CFFileDescriptorCreateRunLoopSource, CFFileDescriptorEnableCallBacks,
    CFFileDescriptorInvalidate, CFFileDescriptorRef, kCFFileDescriptorReadCallBack,
};
use core_foundation_sys::runloop::{
    CFRunLoopActivity, CFRunLoopAddObserver, CFRunLoopAddSource, CFRunLoopGetCurrent,
    CFRunLoopObserverCreate, CFRunLoopObserverInvalidate, CFRunLoopObserverRef, CFRunLoopRunInMode,
    CFRunLoopStop, kCFRunLoopAfterWaiting, kCFRunLoopDefaultMode, kCFRunLoopEntry, kCFRunLoopExit,
};
use tutti_plugin_host::FdEvents;
use tutti_plugin_host::web_time::Instant;

use crate::os::unix::{Descriptor, Waker, Wakes};
use crate::os::{Served, Woken, served};

#[cfg(feature = "in-app")]
pub(crate) mod app_loop;
mod priority;
#[cfg(feature = "in-app")]
pub(crate) mod views;
mod window;
mod workgroup;

pub(crate) use priority::realtime;
pub(crate) use window::{Window, Windows};
pub(crate) use workgroup::{CurrentWorkgroup, Membership};

/// Runs `pass` in an autorelease pool, which what AppKit and a plugin's Objective-C hand out
/// unowned goes into.
pub(crate) fn pool<R>(pass: impl FnOnce() -> R) -> R {
    objc2::rc::autoreleasepool(|_| pass())
}

/// A wait with no end, in seconds.
const FOREVER: f64 = 1e10;

thread_local! {
    /// How many runs of the default mode are on this thread's stack: more than one while a plugin
    /// runs the loop itself, from a call inside ours.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

pub(crate) struct MainLoop {
    wakes: Wakes,
    queue: OwnedFd,
    /// The descriptors and filters that are in the queue for the plugins.
    registered: Vec<(RawFd, i16)>,
    /// The queue on the run loop.
    file: CFFileDescriptorRef,
    observer: CFRunLoopObserverRef,
}

impl MainLoop {
    pub(crate) fn new() -> io::Result<(MainLoop, Waker)> {
        let (reader, writer) = io::pipe()?;
        rustix::io::ioctl_fionbio(&reader, true)?;
        rustix::io::ioctl_fionbio(&writer, true)?;
        let (wakes, waker) = Wakes::new(
            File::from(OwnedFd::from(reader)),
            File::from(OwnedFd::from(writer)),
        );
        // SAFETY: no arguments.
        let queue = unsafe { libc::kqueue() };
        if queue < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a new descriptor that nothing else owns.
        let queue = unsafe { OwnedFd::from_raw_fd(queue) };
        change(
            &queue,
            wakes.reader.as_raw_fd(),
            libc::EVFILT_READ,
            libc::EV_ADD,
        )?;
        // SAFETY: the queue outlives the object, which is invalidated before it is closed (`closeOnInvalidate` is
        // false); the callback needs no context.
        let file = unsafe {
            CFFileDescriptorCreate(
                kCFAllocatorDefault,
                queue.as_raw_fd(),
                0,
                ready,
                ptr::null(),
            )
        };
        if file.is_null() {
            return Err(io::Error::other("no CFFileDescriptor for the main loop"));
        }
        // SAFETY: `file` is live; the run loop retains the source, so this reference is released here.
        unsafe {
            let source = CFFileDescriptorCreateRunLoopSource(kCFAllocatorDefault, file, 0);
            if source.is_null() {
                return Err(io::Error::other("no run loop source for the main loop"));
            }
            CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopDefaultMode);
            CFRelease(source.cast());
        }
        // SAFETY: the callback needs no context. The reference is released in `drop`.
        let observer = unsafe {
            CFRunLoopObserverCreate(
                kCFAllocatorDefault,
                kCFRunLoopEntry | kCFRunLoopExit | kCFRunLoopAfterWaiting,
                1,
                0,
                observe,
                ptr::null_mut(),
            )
        };
        if observer.is_null() {
            return Err(io::Error::other("no run loop observer for the main loop"));
        }
        // SAFETY: both are live.
        unsafe { CFRunLoopAddObserver(CFRunLoopGetCurrent(), observer, kCFRunLoopDefaultMode) };
        let main_loop = MainLoop {
            wakes,
            queue,
            registered: Vec::new(),
            file,
            observer,
        };
        Ok((main_loop, waker))
    }

    /// Runs the run loop once it has something to do, or until `until`: it ends after the first
    /// thing that woke it, so that the caller reads again what that may have changed.
    pub(crate) fn wait<K: Copy>(
        &mut self,
        until: Option<Instant>,
        watch: &[(K, Descriptor)],
        served: &mut dyn Served,
    ) -> Woken<K> {
        self.register(watch);
        served::during(served, || {
            // What AppKit has queued already wakes no run, so there is none to wait for after it.
            let seconds = if window::pump() {
                0.0
            } else {
                until.map_or(FOREVER, |until| {
                    until
                        .saturating_duration_since(Instant::now())
                        .as_secs_f64()
                })
            };
            // SAFETY: `file` is live. A callback is made once, so it is asked for before each run; a queue that is
            // readable now makes it at once.
            unsafe {
                CFFileDescriptorEnableCallBacks(self.file, kCFFileDescriptorReadCallBack);
                CFRunLoopRunInMode(kCFRunLoopDefaultMode, seconds, 1);
            }
            window::pump();
        });
        Woken {
            ready: self.ready(watch),
            called: true,
        }
    }

    /// Makes the queue watch `watch`'s descriptors and no other of the plugins'.
    fn register<K>(&mut self, watch: &[(K, Descriptor)]) {
        let own = self.wakes.reader.as_raw_fd();
        let mut now = Vec::new();
        for (_, d) in watch.iter().filter(|(_, d)| d.fd != own) {
            for (event, filter) in [
                (FdEvents::READ, libc::EVFILT_READ),
                (FdEvents::WRITE, libc::EVFILT_WRITE),
            ] {
                if d.events.contains(event) && !now.contains(&(d.fd, filter)) {
                    now.push((d.fd, filter));
                }
            }
        }
        for &(fd, filter) in self.registered.iter().filter(|old| !now.contains(old)) {
            // One that was closed has left the queue by itself.
            let _ = change(&self.queue, fd, filter, libc::EV_DELETE);
        }
        for &(fd, filter) in &now {
            // Added each time: a number closed and opened again is a new descriptor. A closed one is refused, and so
            // does not wake the loop.
            let _ = change(&self.queue, fd, filter, libc::EV_ADD);
        }
        self.registered = now;
    }

    /// What is ready now, taking the wake if it is.
    fn ready<K: Copy>(&mut self, watch: &[(K, Descriptor)]) -> Vec<(K, Descriptor)> {
        // SAFETY: `kevent` is a plain C struct, for which zeroes are a value.
        let mut events: Vec<libc::kevent> =
            vec![unsafe { std::mem::zeroed() }; self.registered.len() + 1];
        let now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: no changes are given, `events` has room for the count passed, and `now` is a live timespec.
        let count = unsafe {
            libc::kevent(
                self.queue.as_raw_fd(),
                ptr::null(),
                0,
                events.as_mut_ptr(),
                i32::try_from(events.len()).unwrap_or(i32::MAX),
                &now,
            )
        };
        events.truncate(usize::try_from(count).unwrap_or(0));
        let own = self.wakes.reader.as_raw_fd() as usize;
        if events.iter().any(|event| event.ident == own) {
            self.wakes.clear();
        }
        let ready = watch.iter().filter_map(|&(key, d)| {
            let mut happened = FdEvents::empty();
            for event in events
                .iter()
                .filter(|e| e.ident == d.fd as usize && e.ident != own)
            {
                let interest = match event.filter {
                    libc::EVFILT_READ => FdEvents::READ,
                    libc::EVFILT_WRITE => FdEvents::WRITE,
                    _ => continue,
                };
                if d.events.contains(interest) {
                    happened |= interest;
                    if event.flags & (libc::EV_EOF | libc::EV_ERROR) != 0 {
                        happened |= FdEvents::ERROR;
                    }
                }
            }
            let ready = Descriptor {
                fd: d.fd,
                events: happened,
            };
            (!happened.is_empty()).then_some((key, ready))
        });
        ready.collect()
    }
}

impl Drop for MainLoop {
    fn drop(&mut self) {
        // SAFETY: both were created in `new` and are released once, here. Invalidating removes them from the run loop.
        unsafe {
            CFRunLoopObserverInvalidate(self.observer);
            CFRelease(self.observer.cast());
            CFFileDescriptorInvalidate(self.file);
            CFRelease(self.file.cast::<c_void>());
        }
    }
}

/// Adds or deletes one filter of the queue.
fn change(queue: &OwnedFd, fd: RawFd, filter: i16, flags: u16) -> io::Result<()> {
    let change = libc::kevent {
        ident: usize::try_from(fd).map_err(io::Error::other)?,
        filter,
        flags,
        fflags: 0,
        data: 0,
        udata: ptr::null_mut(),
    };
    // SAFETY: one change is read from a live struct, and no events are asked for.
    let done = unsafe {
        libc::kevent(
            queue.as_raw_fd(),
            &change,
            1,
            ptr::null_mut(),
            0,
            ptr::null(),
        )
    };
    if done < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The queue is readable: the run loop is awake, which is all that is needed.
extern "C" fn ready(_: CFFileDescriptorRef, _: usize, _: *mut c_void) {}

/// Ends a run of ours once it has woken: what it then does, a timer of a plugin's among it, may
/// have changed what to wait for. A run a plugin starts inside ours is left alone.
extern "C" fn observe(_: CFRunLoopObserverRef, activity: CFRunLoopActivity, _: *mut c_void) {
    DEPTH.with(|depth| {
        if activity == kCFRunLoopEntry {
            depth.set(depth.get().saturating_add(1));
        } else if activity == kCFRunLoopExit {
            depth.set(depth.get().saturating_sub(1));
        } else if activity == kCFRunLoopAfterWaiting && depth.get() == 1 {
            // SAFETY: the calling thread's own run loop.
            unsafe { CFRunLoopStop(CFRunLoopGetCurrent()) };
        }
    });
}

#[cfg(test)]
mod tests;
