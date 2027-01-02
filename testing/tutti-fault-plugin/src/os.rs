//! What the modes do to the process, and where the library was loaded from.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// How many 5 ms polls a forked copy makes before it ends by itself: a minute.
#[cfg(unix)]
const LINGER_POLLS: u32 = 12_000;

/// Blocks the thread for ever.
pub(crate) fn hang() -> ! {
    loop {
        std::thread::park();
    }
}

/// Blocks until `path` exists.
pub(crate) fn wait_for(path: &Path) {
    while !path.exists() {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The line [`print`] writes to standard output.
const PRINTED: &str = "tutti-fault-plugin was entered";

/// Writes a line to standard output and one to standard error, as a chatty plugin does.
pub(crate) fn print() {
    println!("{PRINTED}");
    eprintln!("{PRINTED}");
}

/// Reads standard input until its end.
pub(crate) fn read_stdin() {
    let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
}

/// Writes the count of this process's descriptors that are sockets to `folder`, as the file named
/// by the process's id.
pub(crate) fn count_sockets(folder: &Path) {
    #[cfg(unix)]
    let sockets = (0..1024)
        .filter(|&fd| {
            // SAFETY: an all-zero `stat` is a valid value, and `fstat` writes it or fails for a
            // number that names no descriptor.
            let mut stat: libc::stat = unsafe { std::mem::zeroed() };
            // SAFETY: as above; `stat` is writable.
            let found = unsafe { libc::fstat(fd, &raw mut stat) };
            found == 0 && stat.st_mode & libc::S_IFMT == libc::S_IFSOCK
        })
        .count();
    #[cfg(not(unix))]
    let sockets = 0;
    // Under another name until it is whole, for who reads the folder.
    let unnamed = folder.join(format!("{}.part", std::process::id()));
    if std::fs::write(&unnamed, sockets.to_string()).is_ok() {
        let _ = std::fs::rename(&unnamed, folder.join(std::process::id().to_string()));
    }
}

/// Writes through an address no process maps: SIGSEGV, or an access violation.
pub(crate) fn segfault() -> ! {
    // SAFETY: none; the write is the fault this mode exists for. Address 1 is not null, so the standard library's
    // debug checks of a null pointer do not turn it into a panic.
    unsafe { std::ptr::write_volatile(std::ptr::dangling_mut::<u8>(), 0) };
    hang()
}

/// The path of the library this code is in.
#[cfg(unix)]
pub(crate) fn module_path() -> Option<PathBuf> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;

    // SAFETY: an all-zero `Dl_info` is a valid value, and `dladdr` writes it.
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    // SAFETY: the address is a function of this library and `info` is writable.
    let found = unsafe { libc::dladdr(module_path as *const libc::c_void, &raw mut info) };
    if found == 0 || info.dli_fname.is_null() {
        return None;
    }
    // SAFETY: on success `dli_fname` is a NUL-terminated string the loader owns for the library's life.
    let name = unsafe { CStr::from_ptr(info.dli_fname) };
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(name.to_bytes())))
}

/// The path of the library this code is in.
#[cfg(windows)]
pub(crate) fn module_path() -> Option<PathBuf> {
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
            module_path as *const u16,
            &raw mut module,
        )
    };
    if found == 0 {
        return None;
    }
    let mut buffer = vec![0u16; 4096];
    // SAFETY: `buffer` is writable for the `size` units given.
    let length = unsafe { GetModuleFileNameW(module, buffer.as_mut_ptr(), 4096) };
    let length = usize::try_from(length)
        .ok()
        .filter(|n| (1..4096).contains(n))?;
    Some(PathBuf::from(std::ffi::OsString::from_wide(
        &buffer[..length],
    )))
}

#[cfg(unix)]
pub(crate) fn sigkill_self() {
    // SAFETY: `kill` of this process takes no pointer.
    unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
}

#[cfg(unix)]
pub(crate) fn close_fd_0() {
    // SAFETY: closing a descriptor is the fault this mode exists for; nothing here uses descriptor 0 afterwards.
    unsafe { libc::close(0) };
}

#[cfg(unix)]
pub(crate) fn fork_and_linger(path: &Path, escape: bool) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let folder = path.parent().unwrap_or(path);
    let (Ok(path), Ok(folder)) = (
        CString::new(path.as_os_str().as_bytes()),
        CString::new(folder.as_os_str().as_bytes()),
    ) else {
        return;
    };
    // SAFETY: `fork` takes no pointer. The copy calls only `setsid`, `close`, `access`, `usleep` and `_exit` (all async-signal-safe),
    // on strings made before the fork, and the original goes on.
    unsafe {
        if libc::fork() == 0 {
            if escape {
                libc::setsid();
                // Out of the group's reach, it must not keep the process's output open either.
                libc::close(1);
                libc::close(2);
            }
            // The copy has no parent watcher, so it ends by itself: when the file exists or its folder is
            // gone (a test makes the file and removes the folder at once), or after a minute if the test died.
            for _ in 0..LINGER_POLLS {
                if libc::access(path.as_ptr(), libc::F_OK) == 0
                    || libc::access(folder.as_ptr(), libc::F_OK) != 0
                {
                    break;
                }
                libc::usleep(5_000);
            }
            libc::_exit(0);
        }
    }
}

#[cfg(not(unix))]
pub(crate) fn sigkill_self() {
    std::process::abort()
}

#[cfg(not(unix))]
pub(crate) fn close_fd_0() {}

/// Windows has no fork: a process of its own, which holds the standard output for a minute or so.
#[cfg(not(unix))]
pub(crate) fn fork_and_linger(_path: &Path, _escape: bool) {
    let _ = std::process::Command::new("cmd")
        .args(["/c", "ping -n 60 127.0.0.1 >nul"])
        .spawn();
}
