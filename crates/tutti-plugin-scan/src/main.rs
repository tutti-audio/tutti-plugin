//! The scanner's child: [`tutti_plugin_scan::run_child`] on the main thread.
#![forbid(unsafe_code)]

fn main() -> std::process::ExitCode {
    tutti_plugin_scan::run_child().into()
}
