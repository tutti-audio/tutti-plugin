//! An X11 error through Xlib, as many plugins' windows make: [`trigger::EDITOR_X_ERROR`].
//!
//! [`trigger::EDITOR_X_ERROR`]: super::trigger::EDITOR_X_ERROR

/// Asks the X server to end a window that is none and waits for its answer, the error `BadWindow`, which Xlib gives
/// to the process's handler.
///
/// # Panics
///
/// Without Xlib or a display: a test that asks for the error needs both.
#[cfg(all(unix, not(target_os = "macos")))]
pub(super) fn make() {
    use std::ffi::{CStr, c_char, c_int, c_ulong, c_void};

    type Open = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    type Destroy = unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int;
    type Sync = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
    type Close = unsafe extern "C" fn(*mut c_void) -> c_int;
    // SAFETY: a C string.
    let xlib = unsafe { libc::dlopen(c"libX11.so.6".as_ptr(), libc::RTLD_NOW) };
    assert!(!xlib.is_null(), "the test plugin needs libX11.so.6");
    let find = |name: &CStr| {
        // SAFETY: the loaded library and a C string.
        let found = unsafe { libc::dlsym(xlib, name.as_ptr()) };
        assert!(!found.is_null(), "libX11 has no {name:?}");
        found
    };
    // SAFETY: each type is the function's in `Xlib.h`.
    let (open, destroy, sync, close) = unsafe {
        (
            std::mem::transmute::<*mut c_void, Open>(find(c"XOpenDisplay")),
            std::mem::transmute::<*mut c_void, Destroy>(find(c"XDestroyWindow")),
            std::mem::transmute::<*mut c_void, Sync>(find(c"XSync")),
            std::mem::transmute::<*mut c_void, Close>(find(c"XCloseDisplay")),
        )
    };
    // SAFETY: null names the display of the environment.
    let display = unsafe { open(std::ptr::null()) };
    assert!(!display.is_null(), "the test plugin needs a display");
    // SAFETY: a display of this function's own, closed last. No window is 0, and the server answers with an error.
    unsafe {
        destroy(display, 0);
        sync(display, 0);
        close(display);
    }
}

/// X11 is not this system's.
#[cfg(not(all(unix, not(target_os = "macos"))))]
pub(super) fn make() {}
