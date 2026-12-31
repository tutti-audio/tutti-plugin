//! A place in an app's audio graph for a plugin: it stays while the plugin in it is loaded,
//! replaced, restarted or saved, its knobs keep what you set, and the audio thread gets the
//! plugin or a gap that fades, never a wait.
//!
//! ```no_run
//! # #[cfg(feature = "server")]
//! # mod example {
//! use std::time::Instant;
//!
//! use tutti_plugin_client::{Plugin, Reports, Server};
//! use tutti_plugin_slot::tutti_plugin_types::{Host, Output, PluginSource, Process, Setup};
//! use tutti_plugin_slot::{PluginSlot, SlotEvent, SlotProcessor};
//!
//! type Slot = PluginSlot<(Plugin, Reports)>;
//! type Failure = Box<dyn std::error::Error>;
//!
//! // Loads `source` into the slot: the first time, for another plugin, and after a crash.
//! fn load(
//!     slot: &mut Slot,
//!     server: &Server,
//!     source: &PluginSource,
//!     host: &Host,
//! ) -> Result<(), Failure> {
//!     let loaded = server.load(source.clone(), host).wait()?;
//!     let call = slot.install(loaded).map_err(|failed| failed.into_parts().1)?;
//!     Ok(slot.wait(call)?)
//! }
//!
//! // On the audio thread, for each block.
//! pub fn play(
//!     processor: &mut SlotProcessor<(Plugin, Reports)>,
//!     block: Process<'_, '_, '_, f32>,
//!     deadline: Instant,
//!     out: &mut Output,
//! ) {
//!     match processor.try_begin() {
//!         // A block that fails or is late is filled by the slot, and an event says what ended.
//!         Ok(mut playing) => drop(playing.process_deadline(block, deadline, out)),
//!         Err(gap) => drop(gap.fill(block.audio_out)),
//!     }
//! }
//!
//! // On the main thread.
//! pub fn run(
//!     server: &Server,
//!     host: Host,
//!     setup: Setup,
//!     first: PluginSource,
//!     second: PluginSource,
//! ) -> Result<(), Failure> {
//!     let mut slot = Slot::new(setup.clone());
//!     load(&mut slot, server, &first, &host)?;
//!     let _processor = slot.processor(); // for `play`
//!
//!     let call = slot.save()?;
//!     let saved = slot.wait(call)?;
//!
//!     // Another plugin in the same place: the one that plays does so until this one is ready.
//!     load(&mut slot, server, &second, &host)?;
//!
//!     while let Some(event) = slot.try_next_event() {
//!         match event {
//!             // Its server is gone, a crash for one. The knobs and the last saved state are
//!             // the slot's, so the new instance gets them.
//!             SlotEvent::Ended(_) => load(&mut slot, server, &second, &host)?,
//!             // The ports or the parameters are others: the old processor gets gaps.
//!             SlotEvent::NeedsNewProcessor => drop(slot.processor()),
//!             _ => {}
//!         }
//!     }
//!
//!     // In another run of the app.
//!     let mut again = Slot::from_saved(saved, setup);
//!     load(&mut again, server, &first, &host)
//! }
//! # }
//! ```
#![forbid(unsafe_code)]
// With no hosting on, there is nothing to put in a slot.
#![cfg_attr(
    not(any(feature = "server", feature = "clap", feature = "vst3", feature = "au")),
    allow(dead_code)
)]

mod calls;
mod events;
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
