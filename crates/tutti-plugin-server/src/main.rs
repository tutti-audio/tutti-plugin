//! The plugin server: [`tutti_plugin_server::run`] on the main thread.
#![forbid(unsafe_code)]

fn main() -> std::process::ExitCode {
    tutti_plugin_server::run().into()
}
