//! What becomes of the app's calls when the server's process hangs, crashes, dies or is not what it should be, over the
//! fault plugin (`tutti-fault-plugin`), whose module entry runs inside a load.

#[path = "../support/mod.rs"]
mod support;

mod crash;
mod fault;
#[cfg(target_os = "macos")]
mod floating;
mod hang;
mod orphan;
mod reports;
mod spawn;
mod wake;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;
