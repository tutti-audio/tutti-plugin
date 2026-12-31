//! A place in an app's audio graph for a plugin: it stays while the plugin in it is loaded,
//! replaced, restarted or saved, its knobs keep what you set, and the audio thread gets the
//! plugin or a gap that fades, never a wait.
#![forbid(unsafe_code)]
#![allow(dead_code, reason = "the events are not here yet")]
mod calls;
mod fade;
mod hosting;
mod knobs;
mod processor;
mod saved;
mod shared;
mod slot;

pub use calls::{Answer, Call, CallId, Setting, SlotEvent};
pub use hosting::Instance;
#[cfg(feature = "server")]
#[doc(hidden)]
pub use hosting::WithReports;
#[doc(hidden)]
pub use hosting::{Activated, Deactivation};
pub use knobs::SlotParams;
pub use processor::{Away, Epoch, Filled, Gap, SlotBlock, SlotProcessor};
pub use saved::{SavedParam, SavedSlot};
pub use slot::PluginSlot;
// The crates whose types the API has.
pub use tutti_buffers;
pub use tutti_events;
pub use tutti_param;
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
