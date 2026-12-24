//! The server the contract's out-of-process cases load into: `tutti-plugin-server` as an app's own build of it, so
//! that the cases never run against a stale one.

use std::alloc::{GlobalAlloc, Layout, System};

use tutti_rt_scope::RealtimeScope;

/// The system's allocator, but an allocation or a free in a `RealtimeScope`, where the server's audio threads run a
/// request, ends the process: the case that sent the request then fails.
struct Checked;

#[global_allocator]
static ALLOCATOR: Checked = Checked;

fn check() {
    if RealtimeScope::is_inside() {
        std::process::abort();
    }
}

// SAFETY: every call goes to `System` with the arguments it was given.
unsafe impl GlobalAlloc for Checked {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        check();
        // SAFETY: the caller keeps `alloc`'s contract, which is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        check();
        // SAFETY: `ptr` came from `System` with `layout`, as every allocation here does.
        unsafe { System.dealloc(ptr, layout) }
    }
}

/// The display a case's server is to use, from the name it was started under (`contract-server--display-7`,
/// `contract-server--no-display`): the client starts a server with its own environment and no arguments, so the cases
/// start this executable through a link so named, and it starts itself again with the environment the name says.
#[cfg(all(unix, not(target_os = "macos")))]
fn redisplay() {
    use std::os::unix::process::CommandExt as _;

    let Some(name) = std::env::args_os().next() else {
        return;
    };
    let name = std::path::Path::new(&name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_owned();
    let Some((_, asked)) = name.split_once("--") else {
        return;
    };
    // The link's target, which is not so named.
    let Ok(exe) = std::env::current_exe() else {
        std::process::abort();
    };
    let mut server = std::process::Command::new(exe);
    match asked.strip_prefix("display-") {
        Some(number) => server.env("DISPLAY", format!(":{number}")),
        None => server.env_remove("DISPLAY"),
    };
    // Returns only on failure. The process, its standard input and the channel's handles are the client's still.
    let _ = server.exec();
    std::process::abort();
}

fn main() -> std::process::ExitCode {
    #[cfg(all(unix, not(target_os = "macos")))]
    redisplay();
    // The Audio Unit is linked into this program, which registers it for itself.
    #[cfg(target_os = "macos")]
    tutti_shared_plugin::register_au();
    tutti_plugin_server::run().into()
}
