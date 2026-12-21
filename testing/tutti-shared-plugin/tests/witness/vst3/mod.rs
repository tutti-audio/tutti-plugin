//! The VST 3 shell through the raw COM API, as a host sees it: the exported factory, objects made by class id, no
//! binding. Every expected figure is written here from the spec (`core::spec`) and the SDK's headers.

#![allow(
    clippy::unnecessary_cast,
    reason = "an SDK enum constant is `c_uint` on unix and `c_int` on Windows, so a cast is a no-op on one of them"
)]

mod buses;
mod factory;
mod host;
mod process;
mod state;
mod transcript;
