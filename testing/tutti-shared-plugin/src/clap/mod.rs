//! The CLAP shell over `clap-sys`: the entry, the factory, one plugin and the extensions it answers.

mod configs;
mod entry;
mod gui;
mod menu;
mod note_names;
mod notices;
mod param_indication;
mod params;
mod plugin;
mod ports;
mod preset_load;
mod presets;
mod remote_controls;
mod run_loop;
mod state;
mod track;

pub use entry::clap_entry;

use std::ffi::{CStr, c_char};

/// Copies `text` into a C array, truncated to fit and always NUL-terminated.
fn fill<const N: usize>(out: &mut [c_char; N], text: &str) {
    out.fill(0);
    for (slot, byte) in out.iter_mut().take(N - 1).zip(text.bytes()) {
        *slot = byte as c_char;
    }
}

/// Whether the C string a host passed is `expected`.
///
/// # Safety
///
/// `id` is null or a NUL-terminated string.
unsafe fn is_id(id: *const c_char, expected: &CStr) -> bool {
    // SAFETY: not null, and NUL-terminated per the caller.
    !id.is_null() && unsafe { CStr::from_ptr(id) } == expected
}
