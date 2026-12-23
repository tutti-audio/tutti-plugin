//! Hosting plugins in process: one load, close and error vocabulary over the CLAP and VST 3 bindings.
//!
//! The crate is a layer that stands on its own: it assumes nothing of a graph, a session or an executor, and a call
//! does what it needs or tells the app to. Each format is a cargo feature (`clap`, `vst3`) and one module over its
//! binding. None is on by default and at least one is required: with neither, the crate does not compile. The feature
//! `ara` (off by default, no format of its own) adds ARA to the formats that are on.
//!
//! - [`Plugin`]: a loaded, inactive plugin. [`Plugin::load`] loads one on the main thread for a [`Host`](tutti_plugin_types::Host) (who is
//!   hosting, and the wake a plugin may raise from any thread). [`Plugin::id`] names it, [`Plugin::close`] ends it, and
//!   `Plugin::as_clap` and `Plugin::as_vst3` (with the format's feature) reach what only one format has.
//! - [`Plugin::ports`] and [`Plugin::params`]: what a plugin declares, read before it is activated.
//! - With the `ara` feature, `Plugin::ara_factory`, `Plugin::bind_ara` and `Plugin::ara_playback_renderer`: ARA on a
//!   loaded plugin, over `tutti-ara`. A bind comes right after the load, before the ports, an activation, a restore or
//!   the editor.
//! - [`Plugin::activate`]: a plugin and a [`Setup`](tutti_plugin_types::Setup) become a [`Controller`] (main thread,
//!   `!Send`) and a [`Processor<F>`](Processor) (`Send`; the sample width is its type). [`Controller::deactivate`] and
//!   [`Controller::close`] take the processor back, so a processor never outlives its activation; a call that did not
//!   happen hands both back ([`Failed`]). A restart is a deactivate and then an activate.
//! - [`Processor::process`]: one [`Process`] block and an [`Output`], with no allocation, lock or wait; a block
//!   that did not run is a [`ProcessError`](tutti_plugin_types::ProcessError).
//! - [`Processor::push_event`] and [`Processor::push_param`]: the events (notes, note expressions, MIDI and SysEx) and
//!   parameter changes of the next block, each at its offset. A refused push gives the item back ([`PushError`](tutti_plugin_types::PushError)). A
//!   control change, channel pressure or pitch bend for a VST 3 plugin is a change of the parameter the plugin mapped it
//!   to when it was activated.
//! - [`Output`]: the events and parameter values the plugin wrote in the last block, in offset order.
//! - [`Processor::flush`]: for an app that runs no blocks, the waiting parameter values to the plugin and what it
//!   writes back.
//! - [`Controller::set`] and [`Controller::value`]: a parameter value is pending until the plugin has taken it, at the
//!   start of a block or in a flush ([`Controller::pending`]). [`Controller::to_plain`],
//!   [`Controller::to_normalized`], [`Controller::value_to_text`] and [`Controller::text_to_value`] convert, and
//!   [`Controller::params`] lists.
//! - [`Plugin::editor`] or [`Controller::editor`]: the plugin's own window, an [`Editor`] in a window of the app's,
//!   sized in [`EditorSize`]. [`Editor::open_in`] takes the answer to the sizes the plugin asks for.
//! - [`param_values`] and [`editor_window`]: the steps of a set and of an open one by one, for a caller whose controller
//!   and processor are apart, or whose window waits for the editor's size.
//! - [`Plugin::run_loop`] or [`Controller::run_loop`]: the plugin's timers and, on unix, file descriptors, a
//!   [`RunLoop`] the app drives from its main loop. On Linux most plugins' windows draw from it.
//! - [`Plugin::take_notices`] and [`Controller::take_notices`]: what the plugin told the host, as [`Notice`](tutti_plugin_types::Notice)s, such as a
//!   restart, changed parameters, a changed state, and the edits its user makes in the plugin's own window.
//!   [`Controller::counts`] counts what went wrong on the main side.
//! - [`Plugin::save`], [`Plugin::restore`], [`Controller::save`] and [`Controller::restore`]: the plugin's [`State`],
//!   its own bytes and the values it had not taken, inactive or while blocks run.
//! - [`Processor::in_gesture`]: whether the plugin's user has a gesture open on a parameter.
//! - [`Deactivated`](tutti_plugin_types::Deactivated) and [`Closed`]: what the end of a plugin answered (a refusal, CLAP's last log messages).
//! - [`Failed`]: a call that consumed a value and did not happen: the value, and the [`Error`] saying why.
//!
//! Every failure is a [`tutti_plugin_types::Error`] whose [`source`](std::error::Error::source) is the binding's own
//! error, so no cause is lost. A block is the exception: a
//! [`ProcessError`](tutti_plugin_types::ProcessError) is made on the audio thread and carries the cause as text. The crates whose types the API has are re-exported.
//!
//! # What an app does
//!
//! - **Loads on the main thread.** [`Plugin::load`] takes a [`MainThreadMarker`], and every call of a [`Plugin`], a
//!   [`Controller`], an [`Editor`] and a [`RunLoop`] stays on that thread.
//! - **Drives the run loop.** It serves [`Plugin::run_loop`] or [`Controller::run_loop`] from its main loop: it waits
//!   until the deadline or a descriptor, then calls [`RunLoop::poll`] or `RunLoop::fd_ready`.
//! - **Runs the platform's event loop for editors on Windows and macOS.** A plugin's window there is drawn and clicked
//!   through Win32 messages and the Cocoa run loop, which the app dispatches on the main thread. A loop that only waits
//!   for the run loop's deadline and descriptors leaves the editor blank and dead.
//! - **Takes notices** ([`Plugin::take_notices`], [`Controller::take_notices`]) after each call into the plugin, after blocks and flushes, and
//!   when the host's wake runs.
//! - **Calls blocks from its audio callback** with nothing to set up: [`Processor::process`], [`Processor::flush`] and
//!   [`Processor::reset`] turn on flush-to-zero and denormals-are-zero around the plugin's call and put the caller's
//!   mode back. The app's own processing is not covered by that.
//! - **Closes the controller after the processor has stopped:** it stops the audio callback, takes the processor back
//!   and calls [`Controller::close`]. Dropping the controller instead waits for a block in flight.
//! - **Minds its working directory.** The layer never changes it, so a plugin that reads files relative to it may not
//!   find them.
//!
//! # What it does not do
//!
//! `as_clap` and `as_vst3` give the binding's plugin on the main thread only: the [`Processor`] has no such way in. So
//! there is no route, while the layer's processor runs, to:
//!
//! - CLAP per-note, per-key and per-channel parameter modulation and values ([`Processor::push_modulation`] and
//!   [`Processor::push_param`] are for every note);
//! - VST 3 chord, scale and text note expressions;
//! - MIDI 2.0 into a plugin (a [`push_event`](Processor::push_event) message is MIDI 1.0);
//! - in-place buffers.
//!
//! [`Plugin::load`] offers a plugin a fixed set of the host's extensions, so a plugin that wants one of these finds none:
//! CLAP transport control, thread pool, track info, context menu, undo, triggers, webview, tuning and resource
//! directories; the CLAP notices that note names, voice info, remote controls, presets or a port's surround or ambisonic
//! layout changed; VST 3 data exchange, progress and bus activation requests. What the plugin itself answers on the
//! main thread (note names, remote controls, preset load, voice info, units, program data and the rest) is reached
//! through `as_clap` and `as_vst3`. For anything else, host the plugin with the binding itself (`tutti_clap`,
//! `tutti_vst3`), which the crate re-exports.
//!
//! ```
//! use tutti_plugin_host::Controller;
//! use tutti_plugin_types::{EditKind, Host, Notice, RestartReasons};
//!
//! let host = Host::new("my host", "1.0").with_wake(|| { /* unpark the thread that takes notices */ });
//! assert_eq!(host.name(), "my host");
//!
//! /// What the app's main thread does after a call into the plugin, after blocks and when woken.
//! fn drain(controller: &mut Controller) -> bool {
//!     let mut restart = false;
//!     for notice in controller.take_notices() {
//!         match notice {
//!             // With `RestartReasons::RELOAD`, close and load again instead.
//!             Notice::Restart(why) => restart = !why.contains(RestartReasons::RELOAD),
//!             Notice::ParamsChanged { .. } => { /* list the parameters, read the values */ }
//!             Notice::StateDirty => { /* mark the project modified */ }
//!             Notice::EditorRequested => { /* open the plugin's editor */ }
//!             Notice::EditorResize(_size) => { /* resize the app's window, then `Editor::set_size` */ }
//!             Notice::EditorClosed => { /* take the editor's window down */ }
//!             Notice::RunLoopChanged => { /* register the run loop's timers and descriptors again */ }
//!             // What the user did in the plugin's own window.
//!             Notice::EditGroupBegin | Notice::EditGroupEnd => { /* one undo step around them */ }
//!             Notice::Edit { id, kind } => match kind {
//!                 EditKind::Begin => { /* begin an automation touch of `id` */ }
//!                 EditKind::Value(value) => {
//!                     let _ = (id, value); // record it
//!                 }
//!                 EditKind::End => { /* end the touch */ }
//!             },
//!             _ => {}
//!         }
//!     }
//!     // The app deactivates and activates the plugin.
//!     restart
//! }
//! ```

#![forbid(unsafe_code)]
// A build with one format leaves unused what only the other needs; the build with both finds what nothing uses.
#![cfg_attr(not(all(feature = "clap", feature = "vst3")), allow(dead_code))]

#[cfg(not(any(feature = "clap", feature = "vst3")))]
compile_error!(
    "tutti-plugin-host needs at least one plugin format: enable the `clap` or the `vst3` feature"
);

mod activate;
#[cfg(feature = "ara")]
mod ara;
#[cfg(not(feature = "ara"))]
#[path = "no_ara.rs"]
mod ara;
#[cfg(feature = "clap")]
mod clap;
mod controller;
mod convert;
mod editor;
pub mod editor_window;
mod edits;
mod error_map;
mod format;
mod input;
mod note_table;
mod notices;
mod param_receiver;
mod param_sender;
pub mod param_values;
mod params;
mod plugin;
mod process;
mod processor;
mod run_loop;
mod state;
#[cfg(feature = "vst3")]
mod vst3;

pub use controller::Controller;
pub use editor::Editor;
pub use keyboard_types;
pub use plugin::Plugin;
pub use processor::Processor;
pub use raw_window_handle;
#[cfg(unix)]
pub use run_loop::FdEvents;
pub use run_loop::RunLoop;
// This and the other whole-crate re-exports: the crates whose types the public API has, so an app names them without
// pinning their revisions itself.
#[cfg(feature = "ara")]
pub use tutti_ara;
pub use tutti_buffers;
#[cfg(feature = "clap")]
pub use tutti_clap;
pub use tutti_events;
pub use tutti_midi1;
pub use tutti_music;
pub use tutti_param;
pub use tutti_plugin_db;
pub use tutti_plugin_types;
pub use tutti_plugin_types::{
    Closed, ControllerCounts, EditorSize, Error, ErrorKind, Failed, InstanceId, LogSeverity,
    Output, PluginLog, Process, ProcessorCounts, State,
};
pub use tutti_rt_main_thread::MainThreadMarker;
pub use tutti_units;
#[cfg(feature = "vst3")]
pub use tutti_vst3;
pub use web_time;
