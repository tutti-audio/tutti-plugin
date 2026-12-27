//! A run loop of the editor's own, as a menu or a dialog of a plugin's runs one: [`trigger::EDITOR_MODAL`].
//!
//! It starts from a timer of the plugin's, so that the plugin's code is under whatever the loop dispatches, and lasts
//! two seconds. It ends by itself: a state that says to stop would wait in a server's queue behind the call that is to
//! wait for the loop. A plugin ended while its loop runs would be called again in freed memory, so it ends the process.
//!
//! [`trigger::EDITOR_MODAL`]: super::trigger::EDITOR_MODAL

use std::cell::{Cell, RefCell};

/// How long the loop lasts, long enough for a client that has heard of it to call.
#[cfg(any(windows, target_os = "macos"))]
const MILLIS: u32 = 2_000;

type Tell = Box<dyn FnOnce()>;

thread_local! {
    static RUNNING: Cell<bool> = const { Cell::new(false) };
    static TELL: RefCell<Option<Tell>> = const { RefCell::new(None) };
}

/// Has the loop run once the thread is back in a loop of its own; `tell` is called when it runs. Does nothing on a
/// system whose hosts keep the thread in no such loop.
pub(crate) fn start(tell: impl FnOnce() + 'static) {
    TELL.set(Some(Box::new(tell)));
    os::later();
}

/// Ends the process when the loop is on the stack: called where the plugin or its editor ends.
pub(crate) fn assert_not_running() {
    if RUNNING.get() {
        std::process::abort();
    }
}

/// Runs `body`, the loop.
#[cfg(any(windows, target_os = "macos"))]
fn running(body: impl FnOnce()) {
    RUNNING.set(true);
    if let Some(tell) = TELL.take() {
        tell();
    }
    body();
    RUNNING.set(false);
}

#[cfg(windows)]
mod os {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, KillTimer, MSG, SetTimer, TranslateMessage, WM_TIMER,
    };

    /// How often the loop's own timer ticks, in milliseconds.
    const TICK: u32 = 10;

    pub(super) fn later() {
        // SAFETY: a timer of the thread's, with no window, whose procedure is a function of this library.
        unsafe { SetTimer(std::ptr::null_mut(), 0, TICK, Some(run)) };
    }

    unsafe extern "system" fn run(_: HWND, _: u32, id: usize, _: u32) {
        // SAFETY: the timer that called, once.
        unsafe { KillTimer(std::ptr::null_mut(), id) };
        super::running(|| {
            // SAFETY: a timer of the thread's, with no window and no procedure, whose ticks the loop below counts.
            let ticks = unsafe { SetTimer(std::ptr::null_mut(), 0, TICK, None) };
            // SAFETY: `MSG` is a plain C struct, for which zeroes are a value.
            let mut message: MSG = unsafe { std::mem::zeroed() };
            let mut left = super::MILLIS / TICK;
            // SAFETY: `message` is writable; a null window takes every message of the thread.
            while left > 0 && unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {
                if message.hwnd.is_null() && message.message == WM_TIMER && message.wParam == ticks
                {
                    left -= 1;
                    continue;
                }
                // SAFETY: the message `GetMessageW` just wrote.
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            // SAFETY: the timer set above.
            unsafe { KillTimer(std::ptr::null_mut(), ticks) };
        });
    }
}

#[cfg(target_os = "macos")]
mod os {
    use std::ffi::c_void;
    use std::ptr;

    use core_foundation_sys::base::{CFRelease, kCFAllocatorDefault};
    use core_foundation_sys::date::CFAbsoluteTimeGetCurrent;
    use core_foundation_sys::runloop::{
        CFRunLoopAddTimer, CFRunLoopGetCurrent, CFRunLoopRunInMode, CFRunLoopTimerCreate,
        CFRunLoopTimerRef, kCFRunLoopDefaultMode,
    };
    use core_foundation_sys::string::{CFStringCreateWithCString, kCFStringEncodingUTF8};

    pub(super) fn later() {
        // SAFETY: a timer that fires once, now, with a function of this library and no context; the run loop retains
        // it, so this reference is released.
        unsafe {
            let timer = CFRunLoopTimerCreate(
                kCFAllocatorDefault,
                CFAbsoluteTimeGetCurrent(),
                0.0,
                0,
                0,
                run,
                ptr::null_mut(),
            );
            CFRunLoopAddTimer(CFRunLoopGetCurrent(), timer, kCFRunLoopDefaultMode);
            CFRelease(timer.cast::<c_void>());
        }
    }

    /// The run loop of AppKit's event tracking, which a menu runs.
    extern "C" fn run(_: CFRunLoopTimerRef, _: *mut c_void) {
        super::running(|| {
            // SAFETY: a NUL-terminated string; the result is released below.
            let mode = unsafe {
                CFStringCreateWithCString(
                    kCFAllocatorDefault,
                    c"NSEventTrackingRunLoopMode".as_ptr(),
                    kCFStringEncodingUTF8,
                )
            };
            // SAFETY: no arguments.
            let end = unsafe { CFAbsoluteTimeGetCurrent() } + f64::from(super::MILLIS) / 1000.0;
            // SAFETY: as above.
            while unsafe { CFAbsoluteTimeGetCurrent() } < end {
                // SAFETY: the live mode, on the thread's own run loop.
                unsafe { CFRunLoopRunInMode(mode, 0.01, 0) };
            }
            // SAFETY: the string created above.
            unsafe { CFRelease(mode.cast::<c_void>()) };
        });
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod os {
    pub(super) fn later() {}
}
