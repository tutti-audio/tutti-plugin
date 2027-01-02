//! A place in an app's audio graph for a plugin: it stays while the plugin in it is loaded,
//! replaced, restarted or saved, its knobs keep what you set, and the audio thread gets the
//! plugin or a gap that fades, never a wait.
//!
//! This is `examples/app.rs`, whole:
//!
#![cfg_attr(feature = "server", doc = "```no_run")]
#![cfg_attr(feature = "server", doc = include_str!("../examples/app.rs"))]
#![cfg_attr(feature = "server", doc = "```")]
#![cfg_attr(not(feature = "server"), doc = "It needs the `server` feature.")]
#![forbid(unsafe_code)]
// With no hosting on, there is nothing to put in a slot.
#![cfg_attr(
    not(any(feature = "server", feature = "clap", feature = "vst3", feature = "au")),
    allow(dead_code)
)]

mod calls;
mod events;
mod fade;
mod handover;
mod hosting;
mod knobs;
mod queue;
mod processor;
mod saved;
mod slot;

pub use calls::{Call, CallId, InstallError, Setting, SlotEvent};
pub use hosting::Instance;
#[cfg(feature = "server")]
#[doc(hidden)]
pub use hosting::WithReports;
#[doc(hidden)]
pub use hosting::{Activated, Deactivation};
pub use knobs::SlotParams;
pub use processor::{Away, Epoch, Gap, SlotBlock, SlotProcessor};
pub use saved::{SavedParam, SavedSlot};
pub use slot::PluginSlot;
// The crates whose types the API has.
pub use tutti_buffers;
pub use tutti_events;
pub use tutti_param;
pub use tutti_plugin_db;
pub use tutti_plugin_types;
pub use tutti_rt_notify;
pub use tutti_units;

// The slot of a plugin in a server goes where the app's tasks do, and a processor to the audio
// thread.
#[cfg(feature = "server")]
const _: () = {
    use tutti_plugin_client::{Plugin, Reports};

    const fn send<T: Send>() {}
    send::<PluginSlot<(Plugin, Reports), f32>>();
    send::<SlotProcessor<(Plugin, Reports), f32>>();
};
