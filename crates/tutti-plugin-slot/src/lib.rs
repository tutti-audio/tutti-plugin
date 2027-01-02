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
//!
//! # Sample types
//!
//! A slot is of `f32` or of `f64`, the samples of your graph, and plays every plugin either way. A
//! plugin that takes the slot's type is given it. One that does not, as most plugins in an `f64`
//! graph (Audio Units all), is activated for the other type, and the slot converts each block's
//! inputs on the way in and outputs on the way out, with buffers made at the activation, so the
//! audio thread allocates nothing. Fades, silence, the tail and the latency are as without it; an
//! `f64` graph gets from such a plugin what an `f32` plugin can play. Nothing is to be set up:
//! [`is_converting`](PluginSlot::is_converting) says which it is, and a restart or another
//! plugin can change it. Through `tutti-plugin-host` or `tutti-plugin-client` alone, an
//! activation for a type the plugin does not take is an error.
//!
//! # Restarts
//!
//! A restart that the plugin asks for, the slot does itself. One that asks for the plugin to be loaded again
//! ([`RestartReasons::RELOAD`](tutti_plugin_types::RestartReasons::RELOAD)) is yours to do: the slot passes it on to
//! you.
//!
//! The first restart is done at once. One asked less than a second after a restart that the plugin asked for is kept,
//! and done once when the second is over, however often it was asked. The slot has no timer: the first block that ends
//! then wakes [`poll_next_event`](PluginSlot::poll_next_event), and the slot's next call does the restart. With no
//! audio running, your next call does it. Before an export,
//! [`start_kept_restart`](PluginSlot::start_kept_restart) has a kept one done first.
//!
//! # ARA
//!
//! With ARA, a plugin such as a pitch editor reads and edits your project's audio. The slot needs
//! no feature for it: turn on `ara` of the crate you load plugins with, `tutti-plugin-client` or
//! `tutti-plugin-host`. You describe the song in a *document*, and connect the plugin to it before
//! the slot has it:
//!
//! 1. Load the plugin.
//! 2. Make a document from the plugin's factory, bind the plugin to it, and give its playback
//!    renderer the regions it plays, as the docs of `tutti_plugin_client::ara` describe. Bind
//!    before you ask for the plugin's ports, which the slot's [`Setup`](tutti_plugin_types::Setup)
//!    is made from.
//! 3. [`install`](PluginSlot::install) it. Keep the `ExtensionInstance` as long as it plays.
//!
#![cfg_attr(feature = "server", doc = "```no_run")]
#![cfg_attr(feature = "server", doc = "use std::error::Error;")]
#![cfg_attr(feature = "server", doc = "use std::time::Duration;")]
#![cfg_attr(feature = "server", doc = "")]
#![cfg_attr(
    feature = "server",
    doc = "use tutti_plugin_client::ara::{DocumentController, ExtensionInstance};"
)]
#![cfg_attr(
    feature = "server",
    doc = "use tutti_plugin_client::tutti_ara::{PlaybackRegionId, Roles};"
)]
#![cfg_attr(
    feature = "server",
    doc = "use tutti_plugin_client::{Plugin, Reports, Server};"
)]
#![cfg_attr(feature = "server", doc = "use tutti_plugin_slot::PluginSlot;")]
#![cfg_attr(
    feature = "server",
    doc = "use tutti_plugin_slot::tutti_plugin_types::Host;"
)]
#![cfg_attr(feature = "server", doc = "")]
#![cfg_attr(
    feature = "server",
    doc = "/// `document` has `region` in it, and is of `server`."
)]
#![cfg_attr(feature = "server", doc = "fn play_region(")]
#![cfg_attr(
    feature = "server",
    doc = "    slot: &mut PluginSlot<(Plugin, Reports)>,"
)]
#![cfg_attr(feature = "server", doc = "    server: &Server,")]
#![cfg_attr(feature = "server", doc = "    document: &DocumentController,")]
#![cfg_attr(feature = "server", doc = "    region: PlaybackRegionId,")]
#![cfg_attr(
    feature = "server",
    doc = ") -> Result<ExtensionInstance, Box<dyn Error>> {"
)]
#![cfg_attr(feature = "server", doc = "    let limit = Duration::from_secs(10);")]
#![cfg_attr(feature = "server", doc = "    let (mut plugin, reports) = server")]
#![cfg_attr(
    feature = "server",
    doc = "        .load(\"PitchEditor.clap\", &Host::new(\"my app\", \"1.0\"))"
)]
#![cfg_attr(feature = "server", doc = "        .wait_timeout(limit)?;")]
#![cfg_attr(
    feature = "server",
    doc = "    let renderer = Roles::PLAYBACK_RENDERER;"
)]
#![cfg_attr(feature = "server", doc = "    let mut bound = plugin")]
#![cfg_attr(
    feature = "server",
    doc = "        .bind_ara(document, renderer, renderer)"
)]
#![cfg_attr(feature = "server", doc = "        .wait_timeout(limit)?;")]
#![cfg_attr(feature = "server", doc = "    plugin")]
#![cfg_attr(
    feature = "server",
    doc = "        .ara_playback_renderer(&mut bound)?"
)]
#![cfg_attr(feature = "server", doc = "        .add_region(region)")]
#![cfg_attr(feature = "server", doc = "        .wait_timeout(limit)?;")]
#![cfg_attr(
    feature = "server",
    doc = "    let call = slot.install((plugin, reports))?;"
)]
#![cfg_attr(feature = "server", doc = "    slot.wait(call)?;")]
#![cfg_attr(feature = "server", doc = "    Ok(bound)")]
#![cfg_attr(feature = "server", doc = "}")]
#![cfg_attr(feature = "server", doc = "```")]
#![cfg_attr(
    not(feature = "server"),
    doc = "The example needs the `server` feature."
)]
//!
//! What this means from then on:
//!
//! - The plugin stays bound while it is the same instance: over
//!   [`configure`](PluginSlot::configure), a restart it asks for,
//!   [`save`](PluginSlot::save) and a new [`processor`](PluginSlot::processor).
//! - Which regions it renders cannot be changed any more: the playback renderer needs the plugin
//!   itself, which the slot now has. What is in the regions you edit in the document as before.
//! - [`save`](PluginSlot::save) and [`restore`](PluginSlot::restore) are about the plugin's own
//!   state and the knobs. The document you store with its `DocumentController`, beside your
//!   project; a restore leaves the plugin bound.
//! - [`replace`](PluginSlot::replace) and [`remove`](PluginSlot::remove) give the instance up, and
//!   its binding with it. Bind the next one before you give it to the slot.
//! - When a server ends, the instance and the document in it are gone. Make the document again
//!   in a new server, bind a new instance and [`install`](PluginSlot::install) it.
//! - Before you take the document apart, [`remove`](PluginSlot::remove) the plugin and wait. A
//!   server lets go of it a moment later: until then the document says it is in use.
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
mod kept;
mod knobs;
mod names;
mod pedals;
mod processor;
mod queue;
mod saved;
mod slot;
mod width;

pub use calls::{Call, CallId, InstallError, SaveError, Setting, SlotEvent, Status};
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
