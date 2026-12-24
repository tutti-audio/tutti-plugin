//! The host's load and close values, with no plugin: what the layer decides before a binding is
//! asked. Apple's own units stand for the Audio Units.

#![allow(
    unsafe_code,
    reason = "the harness has no main thread: a test makes the marker a load takes"
)]

#[cfg(all(feature = "au", target_os = "macos"))]
mod au;
mod failed;
mod features;
mod load;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod load_file;
mod support;
mod threads;
