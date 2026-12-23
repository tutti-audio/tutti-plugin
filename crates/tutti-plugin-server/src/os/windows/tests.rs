use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tutti_plugin_host::web_time::Instant;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use super::MainLoop;
use crate::os::tests::Unserved;

static FIRED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn fired(_: HWND, _: u32, _: usize, _: u32) {
    FIRED.store(true, Ordering::SeqCst);
}

/// A `WM_TIMER` of a plugin's own reaches its procedure from inside the waits.
#[test]
fn a_windows_timer_is_dispatched() {
    let (mut main_loop, _waker) = MainLoop::new().expect("a main loop");
    // SAFETY: a thread timer, with no window, calling `fired`.
    let timer = unsafe { SetTimer(ptr::null_mut(), 0, 10, Some(fired)) };
    assert_ne!(timer, 0, "no timer");
    // Only a hang runs this out.
    let until = Instant::now() + Duration::from_secs(60);
    while !FIRED.load(Ordering::SeqCst) && Instant::now() < until {
        let _ = main_loop.wait::<()>(Some(until), &[], &mut Unserved);
    }
    // SAFETY: the timer made above, of this thread.
    unsafe { KillTimer(ptr::null_mut(), timer) };
    assert!(FIRED.load(Ordering::SeqCst), "the timer never ran");
}
