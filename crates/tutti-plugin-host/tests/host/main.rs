//! The host's load and close values, with no plugin: what the layer decides before a binding is
//! asked.

#![allow(
    unsafe_code,
    reason = "the harness has no main thread: a test makes the marker a load takes"
)]

mod failed;
mod features;
mod load;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod load_file;
mod support;
mod threads;
