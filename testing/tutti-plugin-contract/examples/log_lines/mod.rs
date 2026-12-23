//! The ARA test plugin's log, read through the doors of a library of it that is open.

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
