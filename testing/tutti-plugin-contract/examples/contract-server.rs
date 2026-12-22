//! The server the contract's out-of-process cases load into: `tutti-plugin-server` as an app's own build of it, so
//! that the cases never run against a stale one.

fn main() -> std::process::ExitCode {
    tutti_plugin_server::run()
}
