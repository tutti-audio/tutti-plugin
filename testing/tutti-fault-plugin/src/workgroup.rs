//! Whether a thread is in an audio workgroup, which macOS says only by refusing it another.

use std::ffi::{c_char, c_void};
use std::ptr::{self, NonNull};
use std::sync::OnceLock;

use tutti_ipc_workgroup::Workgroup;

/// `OS_CLOCK_MACH_ABSOLUTE_TIME`.
const MACH_ABSOLUTE_TIME: u32 = 32;

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioWorkIntervalCreate(name: *const c_char, clock: u32, attr: *mut c_void) -> *mut c_void;
}

/// Whether the calling thread is in a workgroup.
pub(crate) fn is_joined() -> bool {
    own().join().is_err()
}

/// A workgroup of the plugin's own, which no other thread is in.
fn own() -> &'static Workgroup {
    static OWN: OnceLock<Workgroup> = OnceLock::new();
    OWN.get_or_init(new_workgroup)
}

/// A new workgroup, which stands in a test for the one of an audio device.
///
/// # Panics
///
/// The system makes none.
#[must_use]
pub fn new_workgroup() -> Workgroup {
    // SAFETY: a NUL-terminated name, a clock of `os/clock.h` and no attributes.
    let object = unsafe {
        AudioWorkIntervalCreate(
            c"tutti-fault-plugin".as_ptr(),
            MACH_ABSOLUTE_TIME,
            ptr::null_mut(),
        )
    };
    let object = NonNull::new(object).expect("the system makes a workgroup");
    // SAFETY: a new workgroup, whose one reference the call returned.
    unsafe { Workgroup::from_raw(object) }
}
