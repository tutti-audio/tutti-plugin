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

fn main() -> std::process::ExitCode {
    tutti_plugin_server::run()
}
