//! The test plugin the host's contract opens: one library exporting every format the layer hosts, configured only
//! through its state and read back through the state it saves.
//!
//! It depends on the format bindings' C headers (`clap-sys` for the CLAP shell, `tutti-vst3-sys` for the VST 3 shell) and on no tutti crate, so it is an independent
//! test plugin of what a host sends. There is no exported control function or environment variable: a test
//! `restore`s a state blob (the config word, then the parameter values, see [`transcript`]) to configure it (the value of
//! the `Script` parameter also makes it tell its host something, a run-time trigger), and
//! `save`s to read what the host did, in the order the plugin received it and before it repaired anything.
//! Two things no state reaches. The preset discovery factory, which no instance owns, reads the folder
//! `<library path>.presets`, whose files say what it answers (`src/clap/presets.rs`). A CLAP or VST 3 activation
//! waits while the file `<library path>.activate-gate` is there, which a test removes to let it go on
//! (`src/core/gate.rs`).
//!
//! The test plugin records what the host sent before it clamps, rounds or orders anything, so the transcript shows the
//! raw value. The CLAP entry is [`clap_entry`] and the plugin `tutti.shared`; the VST 3 module is [`GetPluginFactory`]
//! with the module entry points of each OS, listing one effect class and its separate controller class. On macOS
//! `register_au` registers the Audio Unit in the caller's process. What the plugin
//! declares (ids, ranges, defaults, ports) is `core::spec`; the contract copies those figures by hand and never imports
//! them.
#![allow(
    unsafe_code,
    reason = "a plugin is a C ABI: the library exports raw entry points and implements the host's callbacks"
)]

#[cfg(target_os = "macos")]
mod au;
mod clap;
mod core;
pub mod transcript;
mod vst3;
mod window;

#[cfg(target_os = "macos")]
pub use au::{register_au, state_property_list, transcript_blob};
pub use clap::clap_entry;
pub use core::spec::CLAP_ID;
pub use vst3::GetPluginFactory;
pub use window::Window;
