//! The test plugin through the raw CLAP C API, as a host sees it: no layer, no binding.
//!
//! Every expected figure is written here from the spec (`core::spec`), never read from the plugin's constants.

mod entry;
mod host;
mod params;
mod ports;
mod state;
mod transcript;
mod vst3;
