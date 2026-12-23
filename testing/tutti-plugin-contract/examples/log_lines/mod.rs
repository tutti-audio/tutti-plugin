//! The doors of a library of the ARA test plugin that is open: its log, and what it answers for a region's head and
//! tail time.

use std::ffi::{CStr, c_char};

use libloading::{Library, Symbol};

pub(crate) fn lines(library: &Library) -> Vec<String> {
    // SAFETY: the shell's doors, whose signatures these are; a line is NUL-terminated and lives until the log is
    // cleared, which nothing here does.
    unsafe {
        let len: Symbol<'_, extern "C" fn() -> usize> =
            library.get(b"ara_shell_log_len\0").expect("the door");
        let line: Symbol<'_, extern "C" fn(usize) -> *const c_char> =
            library.get(b"ara_shell_log_line\0").expect("the door");
        (0..len())
            .map(|i| CStr::from_ptr(line(i)).to_string_lossy().into_owned())
            .collect()
    }
}

// Each program that has these doors uses some of them.
#[allow(dead_code, reason = "shared by programs that use one or the other")]
pub(crate) fn set_head_tail(library: &Library, head: f64, tail: f64) {
    // SAFETY: the shell's door, whose signature this is; nothing calls the plugin while its caller does.
    unsafe {
        let set: Symbol<'_, extern "C" fn(f64, f64)> =
            library.get(b"ara_shell_set_head_tail\0").expect("the door");
        set(head, tail);
    }
}
