use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use core_foundation_sys::base::{CFRelease, kCFAllocatorDefault};
use core_foundation_sys::date::CFAbsoluteTimeGetCurrent;
use core_foundation_sys::runloop::{
    CFRunLoopAddTimer, CFRunLoopGetCurrent, CFRunLoopTimerCreate, CFRunLoopTimerRef,
    kCFRunLoopDefaultMode,
};

use super::MainLoop;
use crate::os::tests::Unserved;

static FIRED: AtomicBool = AtomicBool::new(false);

extern "C" fn fired(_: CFRunLoopTimerRef, _: *mut c_void) {
    FIRED.store(true, Ordering::SeqCst);
}

/// A run-loop timer of a plugin's own runs inside a wait that has no end of its own, and the wait then returns.
#[test]
fn a_timer_of_the_run_loop_runs_and_the_wait_returns() {
    let (done, is_done) = mpsc::channel();
    thread::spawn(move || {
        let (mut main_loop, _waker) = MainLoop::new().expect("a main loop");
        // SAFETY: the callback needs no context; the run loop retains the timer.
        unsafe {
            let at = CFAbsoluteTimeGetCurrent() + 0.01;
            let timer =
                CFRunLoopTimerCreate(kCFAllocatorDefault, at, 0.0, 0, 0, fired, ptr::null_mut());
            CFRunLoopAddTimer(CFRunLoopGetCurrent(), timer, kCFRunLoopDefaultMode);
            CFRelease(timer.cast::<c_void>());
        }
        while !FIRED.load(Ordering::SeqCst) {
            let _ = main_loop.wait::<()>(None, &[], &mut Unserved);
        }
        let _ = done.send(());
    });
    is_done
        .recv_timeout(Duration::from_secs(60))
        .expect("the wait returns after the timer");
}
