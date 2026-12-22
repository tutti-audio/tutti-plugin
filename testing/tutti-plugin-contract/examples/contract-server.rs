//! The server the contract's out-of-process cases load into: `tutti-plugin-server` as an app's own build of it, so
//! that the cases never run against a stale one.

/// The server's audio threads run a request inside `assert_no_alloc`: with this allocator an allocation or a free there
/// stops the server, which fails the case that sent the request.
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

fn main() -> std::process::ExitCode {
    tutti_plugin_server::run()
}
