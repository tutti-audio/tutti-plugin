//! The probe child: [`tutti_plugin_probe::run`] on the main thread.
#![forbid(unsafe_code)]

fn main() -> std::process::ExitCode {
    tutti_plugin_probe::run().into()
}
