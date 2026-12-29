//! A gate a test shuts on activation, so that it can see a host while a plugin is slow to start: the
//! one thing besides the preset folder that a file beside the library configures.
//!
//! While `<library path>.activate-gate` is there, an activation of any instance of that copy of the
//! library (CLAP's `activate`, VST 3's `setActive(true)`) writes `<library path>.activate-waiting`
//! and returns only when the gate file is removed. The library path is that of the file the loader
//! opened, which in a macOS VST 3 bundle is the binary inside it. A state could not carry this: the
//! test lets an activation go on while the plugin is inside it, and hears from it there, also in
//! another process.
//!
//! An Audio Unit has no library of its own to put a file beside, and takes no notice of a gate.

use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Only a test that never opens its gate runs this out.
const LIMIT: Duration = Duration::from_secs(60);

/// Returns once the gate is open; false when it was still shut after [`LIMIT`], which fails the
/// activation.
pub(crate) fn pass() -> bool {
    let Some(library) = library_path() else {
        return true;
    };
    let beside = |suffix: &str| {
        let mut path = library.clone().into_os_string();
        path.push(suffix);
        PathBuf::from(path)
    };
    let gate = beside(".activate-gate");
    if !gate.exists() {
        return true;
    }
    // A test that cannot see this file waits in vain and fails; the gate holds nonetheless.
    let _ = std::fs::write(beside(".activate-waiting"), []);
    let start = Instant::now();
    while gate.exists() {
        if start.elapsed() > LIMIT {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

/// The path of the library this code is in.
#[cfg(unix)]
fn library_path() -> Option<PathBuf> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;

    // SAFETY: an all-zero `Dl_info` is a valid value, and `dladdr` writes it.
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    // SAFETY: the address is a function of this library and `info` is writable.
    let found = unsafe { libc::dladdr(library_path as *const libc::c_void, &raw mut info) };
    if found == 0 || info.dli_fname.is_null() {
        return None;
    }
    // SAFETY: on success `dli_fname` is a NUL-terminated string the loader keeps for the library's
    // life.
    let name = unsafe { CStr::from_ptr(info.dli_fname) };
    Some(PathBuf::from(OsStr::from_bytes(name.to_bytes())))
}

/// The path of the library this code is in.
#[cfg(windows)]
fn library_path() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;

    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };

    let mut module = std::ptr::null_mut();
    // SAFETY: the address is a function of this library and `module` is a writable handle.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            library_path as *const u16,
            &raw mut module,
        )
    };
    if found == 0 {
        return None;
    }
    let mut buffer = [0u16; 4096];
    // SAFETY: `buffer` is writable for the 4096 units given.
    let length = unsafe { GetModuleFileNameW(module, buffer.as_mut_ptr(), 4096) };
    let length = usize::try_from(length)
        .ok()
        .filter(|n| (1..4096).contains(n))?;
    Some(PathBuf::from(std::ffi::OsString::from_wide(
        &buffer[..length],
    )))
}
