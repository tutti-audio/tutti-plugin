//! A place on the app's own run loop, for a server inside the app: a source for the wake and a
//! timer, in the loop's common modes, so that a menu held open or a modal panel of the app's does
//! not stop the server. Nothing else of the process is touched.
//!
//! It is registered for good and never removed: every pointer the run loop has is to what is
//! leaked.

use std::cell::{Cell, OnceCell};
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;

use core_foundation_sys::base::{CFRelease, kCFAllocatorDefault};
use core_foundation_sys::date::CFAbsoluteTimeGetCurrent;
use core_foundation_sys::filedescriptor::{
    CFFileDescriptorContext, CFFileDescriptorCreate, CFFileDescriptorCreateRunLoopSource,
    CFFileDescriptorEnableCallBacks, CFFileDescriptorRef, kCFFileDescriptorReadCallBack,
};
use core_foundation_sys::runloop::{
    CFRunLoopActivity, CFRunLoopAddObserver, CFRunLoopAddSource, CFRunLoopAddTimer,
    CFRunLoopContainsObserver, CFRunLoopCopyCurrentMode, CFRunLoopGetCurrent,
    CFRunLoopObserverContext, CFRunLoopObserverCreate, CFRunLoopObserverRef, CFRunLoopTimerContext,
    CFRunLoopTimerCreate, CFRunLoopTimerRef, CFRunLoopTimerSetNextFireDate, kCFRunLoopCommonModes,
    kCFRunLoopEntry, kCFRunLoopExit,
};
use tutti_plugin_host::web_time::Instant;

use crate::os::unix::{Waker, Wakes};

/// A time that never comes, in seconds from now.
const NEVER: f64 = 1e10;

/// What the run loop calls.
pub(crate) trait Fired {
    /// Does the work there is. `is_nested` says that the loop runs inside one of its own
    /// callbacks. Returns when it is to be called again, woken or not.
    fn fire(&self, is_nested: bool) -> Option<Instant>;

    /// Whether a nested call left something for one that is not.
    fn has_deferred(&self) -> bool;
}

pub(crate) struct AppLoop {
    wakes: Wakes,
    file: Cell<CFFileDescriptorRef>,
    timer: Cell<CFRunLoopTimerRef>,
    /// How many runs of the loop are on the stack, of those begun since this was added.
    runs: Cell<usize>,
    fired: OnceCell<&'static dyn Fired>,
    /// How often it called for a wake and for its timer, when last, and in how many seconds it was
    /// to call again, for [`describe`](AppLoop::describe).
    wake_calls: Cell<u64>,
    timer_calls: Cell<u64>,
    last_call: Cell<Option<Instant>>,
    next_call_in: Cell<f64>,
}

impl AppLoop {
    /// One for this thread's loop, not yet on it, and the wake that calls it.
    pub(crate) fn new() -> io::Result<(&'static AppLoop, Waker)> {
        let (reader, writer) = io::pipe()?;
        rustix::io::ioctl_fionbio(&reader, true)?;
        rustix::io::ioctl_fionbio(&writer, true)?;
        let (wakes, waker) = Wakes::new(
            File::from(OwnedFd::from(reader)),
            File::from(OwnedFd::from(writer)),
        );
        let app_loop = Box::leak(Box::new(AppLoop {
            wakes,
            file: Cell::new(ptr::null_mut()),
            timer: Cell::new(ptr::null_mut()),
            runs: Cell::new(0),
            fired: OnceCell::new(),
            wake_calls: Cell::new(0),
            timer_calls: Cell::new(0),
            last_call: Cell::new(None),
            next_call_in: Cell::new(NEVER),
        }));
        Ok((app_loop, waker))
    }

    /// Adds it to the current thread's loop, which calls `fired` from then on.
    pub(crate) fn start(&'static self, fired: &'static dyn Fired) -> io::Result<()> {
        let _ = self.fired.set(fired);
        let info = ptr::from_ref(self).cast_mut().cast::<c_void>();
        let failed = || io::Error::other("no source for the app's run loop");
        let context = CFFileDescriptorContext {
            version: 0,
            info,
            retain: None,
            release: None,
            copyDescription: None,
        };
        // SAFETY: the descriptor and `info` live as long as the process; the context is copied.
        let file = unsafe {
            CFFileDescriptorCreate(
                kCFAllocatorDefault,
                self.wakes.reader.as_raw_fd(),
                0,
                ready,
                &context,
            )
        };
        if file.is_null() {
            return Err(failed());
        }
        self.file.set(file);
        let mut context = CFRunLoopTimerContext {
            version: 0,
            info,
            retain: None,
            release: None,
            copyDescription: None,
        };
        // SAFETY: `info` lives as long as the process; the context is copied. The interval is so long that the timer
        // fires when it is set to, and it stays valid.
        let timer = unsafe {
            CFRunLoopTimerCreate(
                kCFAllocatorDefault,
                CFAbsoluteTimeGetCurrent() + NEVER,
                NEVER,
                0,
                0,
                due,
                &mut context,
            )
        };
        let mut context = CFRunLoopObserverContext {
            version: 0,
            info,
            retain: None,
            release: None,
            copyDescription: None,
        };
        // SAFETY: as above.
        let observer = unsafe {
            CFRunLoopObserverCreate(
                kCFAllocatorDefault,
                kCFRunLoopEntry | kCFRunLoopExit,
                1,
                0,
                observe,
                &mut context,
            )
        };
        if timer.is_null() || observer.is_null() {
            return Err(failed());
        }
        self.timer.set(timer);
        // SAFETY: all are live and are never released, so the loop holds valid ones for good.
        unsafe {
            let source = CFFileDescriptorCreateRunLoopSource(kCFAllocatorDefault, file, 0);
            if source.is_null() {
                return Err(failed());
            }
            let run_loop = CFRunLoopGetCurrent();
            CFRunLoopAddSource(run_loop, source, kCFRunLoopCommonModes);
            CFRelease(source.cast());
            CFRunLoopAddTimer(run_loop, timer, kCFRunLoopCommonModes);
            CFRunLoopAddObserver(run_loop, observer, kCFRunLoopCommonModes);
            // Added from inside a run, whose entry the observer has not seen. It is counted only
            // where its exit will be: a run in a mode the observer is not in would count for good.
            let mode = CFRunLoopCopyCurrentMode(run_loop);
            if !mode.is_null() {
                if CFRunLoopContainsObserver(run_loop, observer, mode) != 0 {
                    self.runs.set(1);
                }
                CFRelease(mode.cast());
            }
            CFFileDescriptorEnableCallBacks(file, kCFFileDescriptorReadCallBack);
        }
        Ok(())
    }

    /// What the run loop has done with it, in words.
    pub(crate) fn describe(&self) -> String {
        let next = self.next_call_in.get();
        format!(
            "app loop: {} runs on the stack; called {} times for a wake and {} for the timer, last \
             {:?} ago; then asked to be called {}",
            self.runs.get(),
            self.wake_calls.get(),
            self.timer_calls.get(),
            self.last_call.get().map(|at| at.elapsed()),
            if next >= NEVER {
                "on a wake alone".to_owned()
            } else {
                format!("in {next:.3} s")
            },
        )
    }

    /// Has the loop call at its next turn, from its own thread.
    pub(crate) fn fire_soon(&self) {
        self.set_timer(0.0);
    }

    fn set_timer(&self, seconds: f64) {
        let timer = self.timer.get();
        if !timer.is_null() {
            // SAFETY: never released once set.
            unsafe { CFRunLoopTimerSetNextFireDate(timer, CFAbsoluteTimeGetCurrent() + seconds) };
        }
    }

    /// One call, with no panic let into the run loop's C frames.
    fn call(&self) {
        let Some(&fired) = self.fired.get() else {
            return;
        };
        // Set first: a nested call sets its own, and this one's answer is the later word.
        self.set_timer(NEVER);
        let is_nested = self.runs.get() > 1;
        let due = catch_unwind(AssertUnwindSafe(|| super::pool(|| fired.fire(is_nested))));
        // After the pool: a view closed in this turn lives on into the pool around it.
        super::views::release_closed();
        let seconds = match due {
            Ok(Some(due)) => due.saturating_duration_since(Instant::now()).as_secs_f64(),
            _ => NEVER,
        };
        self.next_call_in.set(seconds);
        self.last_call.set(Some(Instant::now()));
        self.set_timer(seconds);
    }
}

/// # Safety
///
/// `info` is the [`AppLoop`] that `start` gave the run loop, which is leaked.
unsafe fn app_loop<'a>(info: *mut c_void) -> &'a AppLoop {
    // SAFETY: by the function's own rule.
    unsafe { &*info.cast::<AppLoop>() }
}

extern "C" fn ready(file: CFFileDescriptorRef, _: usize, info: *mut c_void) {
    // SAFETY: the context `start` made.
    let app_loop = unsafe { app_loop(info) };
    // The wake is taken and asked for again before the call, so that what is left meanwhile wakes again, and a call
    // from inside this one finds the descriptor quiet.
    app_loop.wake_calls.set(app_loop.wake_calls.get() + 1);
    app_loop.wakes.clear();
    // SAFETY: the descriptor whose callback this is.
    unsafe { CFFileDescriptorEnableCallBacks(file, kCFFileDescriptorReadCallBack) };
    app_loop.call();
}

extern "C" fn due(_: CFRunLoopTimerRef, info: *mut c_void) {
    // SAFETY: the context `start` made.
    let app_loop = unsafe { app_loop(info) };
    app_loop.timer_calls.set(app_loop.timer_calls.get() + 1);
    app_loop.call();
}

/// Counts the runs on the stack, and has what a nested call left done once the loop is out of it.
extern "C" fn observe(_: CFRunLoopObserverRef, activity: CFRunLoopActivity, info: *mut c_void) {
    // SAFETY: the context `start` made.
    let app_loop = unsafe { app_loop(info) };
    if activity == kCFRunLoopEntry {
        app_loop.runs.set(app_loop.runs.get() + 1);
        return;
    }
    // A run begun before this was added ends uncounted.
    app_loop.runs.set(app_loop.runs.get().saturating_sub(1));
    if app_loop.runs.get() <= 1
        && app_loop
            .fired
            .get()
            .is_some_and(|fired| fired.has_deferred())
    {
        app_loop.fire_soon();
    }
}
