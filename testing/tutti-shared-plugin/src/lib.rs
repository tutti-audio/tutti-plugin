//! The witness the host's contract opens: one library exporting every format the layer hosts, configured only
//! through its state and read back through the state it saves.
//!
//! It depends on the format bindings' C headers (`clap-sys`, with the CLAP shell) and on no tutti crate, so it is an independent
//! witness of what a host sends. There is no exported control function, environment variable or file: a test
//! `restore`s a state blob (the config word, then the parameter values, see [`transcript`]) to configure it, and
//! `save`s to read what the host did, in the order the plugin received it and before it repaired anything.
//!
//! The witness records what the host sent before it clamps, rounds or orders anything, so the transcript shows the raw
//! value. The CLAP entry is [`clap_entry`]; the plugin is `tutti.shared`. What the plugin declares (ids, ranges,
//! defaults, ports) is `core::spec`; the contract copies those figures by hand and never imports them.
#![allow(
    unsafe_code,
    reason = "a plugin is a C ABI: the library exports raw entry points and implements the host's callbacks"
)]

mod clap;
mod core;
pub mod transcript;

pub use clap::clap_entry;
pub use core::spec::CLAP_ID;
