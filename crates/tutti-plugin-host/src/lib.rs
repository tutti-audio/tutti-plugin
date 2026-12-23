//! Runs CLAP and VST 3 plugins inside your app's process.
//!
//! Most apps should use the [`tutti-plugin`](https://github.com/tutti-audio/tutti-plugin) crate, which includes this
//! one and can also scan for plugins and run them in a separate process.
//!
//! # Overview
//!
//! A plugin is first loaded, then activated to play:
//!
//! 1. [`Plugin::load`] opens the plugin file. The plugin is loaded but not playing.
//! 2. [`Plugin::activate`] prepares it for a sample rate and block size, and gives you two halves: a [`Controller`] for
//!    the main thread and a [`Processor`] for the audio thread.
//! 3. [`Processor::process`] makes audio, one block at a time.
//! 4. [`Controller::close`] takes both halves back and closes the plugin.
//!
//! ```no_run
//! use tutti_plugin_host::{MainThreadMarker, Output, Plugin, Process};
//! use tutti_plugin_host::tutti_buffers::{ChannelCount, MaxBlock, PlanesMut};
//! use tutti_plugin_host::{Host, Layout, Setup};
//! use tutti_plugin_host::tutti_units::{SampleRate, Samples};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // Load the plugin.
//! let main_thread = MainThreadMarker::new().ok_or("not on the main thread")?;
//! let mut plugin = Plugin::load("Synth.clap", &Host::new("my app", "1.0"), main_thread)?;
//!
//! // Activate it for 48 kHz and blocks of 512 samples.
//! let block_size = Samples::new(512);
//! let layout = Layout::default_for(&plugin.ports()?);
//! let setup = Setup::new(SampleRate::HZ_48000, MaxBlock::new(block_size).unwrap(), layout);
//! let mut output = Output::new(&setup.capacity);
//! let (controller, mut processor) = plugin.activate::<f32>(setup)?;
//!
//! // Make one block of stereo audio. A real app does this in its audio callback.
//! let mut samples = [0.0; 2 * 512];
//! let stereo = PlanesMut::new(&mut samples, ChannelCount::STEREO)?;
//! processor.process(Process::new(block_size).audio_out(&mut [stereo]), &mut output)?;
//!
//! controller.close(processor)?;
//! # Ok(())
//! # }
//! ```
//!
//! # What you can do with a plugin
//!
//! | Task | Where |
//! |---|---|
//! | Send notes and MIDI | [`Processor::push_event`] |
//! | Automate a parameter | [`Processor::push_param`] |
//! | Change a parameter from your app | [`Controller::set`] |
//! | Save and restore the state | [`Controller::save`], [`Controller::restore`] |
//! | Show the plugin's window | [`Controller::editor`] |
//! | Find out what the plugin wants | [`Controller::take_notices`] |
//!
//! # What your app has to do
//!
//! - **Use the main thread.** Load a plugin on the main thread, and make every call except the [`Processor`]'s there.
//! - **Take the notices.** Call [`Controller::take_notices`] regularly. It is how a plugin asks for a restart or
//!   reports a knob your user turned.
//! - **Serve the run loop.** Plugins have timers that your main loop has to run. See [`RunLoop`].
//! - **Run an event loop for windows.** On Windows and macOS a plugin's window works only while your app runs the
//!   platform's event loop on the main thread.
//! - **Mind the working directory.** This crate never changes it, so a plugin that looks for files relative to it may
//!   not find them.
//! - **Stop the audio before closing.** Closing takes the [`Processor`] back, so stop your audio callback first.
//!
//! # Errors
//!
//! Calls return an [`Error`] with a [`kind`](Error::kind) to act on. If the format's own error is the cause, it is the
//! [`source`](std::error::Error::source). A call that takes a value and fails gives the value back in a [`Failed`]. On
//! the audio thread, a failed block is a [`ProcessError`], and an event or change
//! that is refused comes back in a [`PushError`]. Neither allocates.
//!
//! # Features
//!
//! - `clap` and `vst3`: the plugin formats. Both are off by default, and you need at least one.
//! - `ara`: Audio Random Access, for plugins such as pitch editors that read a whole recording. Bind the plugin to a
//!   document right after loading it, before anything else.
//!
//! # Limits
//!
//! While a plugin is active, these are not possible:
//!
//! - CLAP parameter values and modulation for a single note, key or channel.
//! - VST 3 note expressions for chords, scales and text.
//! - Sending MIDI 2.0 to a plugin directly. [`Event::Midi`] is MIDI 1.0; the
//!   `tutti-plugin-ump` crate converts.
//! - Processing audio in place, with one buffer for input and output.
//!
//! These host features are not offered to plugins:
//!
//! - CLAP: transport control, thread pool, context menu, undo, triggers, webview, tuning and resource
//!   folders.
//! - CLAP: changes of note names, voice info, remote controls, presets and surround or ambisonic layouts are not
//!   reported.
//! - VST 3: data exchange, progress and requests to switch a bus on.
//!
//! For other features of one format, use `as_clap` and `as_vst3` on a [`Plugin`] or [`Controller`]. If that is not
//! enough, use the `tutti_clap` and `tutti_vst3` crates directly. Both are re-exported here.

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
mod edits;
mod error_map;
mod format;
mod input;
mod note_table;
mod notices;
mod param_receiver;
mod param_sender;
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
    Activation, AudioPort, Capacity, Closed, ControllerCounts, Deactivated, Direction, EditKind,
    EditorSize, Error, ErrorKind, Event, EventPort, Expression, Failed, Host, InstanceId, Layout,
    LayoutError, LogSeverity, NoteId, Notice, OutEvent, OutNoteId, OutOfRange, Output, ParamChange,
    ParamFlags, ParamId, ParamInfo, ParamInfoError, ParamModulation, ParamRange, PluginLog,
    PluginSource, Ports, Process, ProcessError, ProcessMode, ProcessorCounts, PushError,
    PushErrorKind, RangeError, RestartReasons, Role, Setup, State, Transport, Wake,
};
pub use tutti_plugin_types::{bitflags, dpi};
pub use tutti_rt_main_thread::MainThreadMarker;
pub use tutti_units;
#[cfg(feature = "vst3")]
pub use tutti_vst3;
pub use web_time;
