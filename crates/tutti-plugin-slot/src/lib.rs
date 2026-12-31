//! A place in an app's audio graph for a plugin: it stays while the plugin in it is loaded,
//! replaced, restarted or saved, its knobs keep what you set, and the audio thread gets the
//! plugin or a gap that fades, never a wait.
#![forbid(unsafe_code)]

mod saved;

pub use saved::{SavedParam, SavedSlot};
// The crates whose types the API has.
pub use tutti_plugin_types;
pub use tutti_units;
