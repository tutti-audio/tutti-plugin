//! Runs CLAP and VST 3 plugins, and Audio Units on macOS, inside your app's process.
//!
//! A *plugin* is an instrument or effect, built by someone else, that your app loads at run time.
//! Your app is then its *host*. CLAP, VST 3 and Audio Units are the *formats* a plugin comes in,
//! and this crate gives them the same types.
//!
//! Most apps should use the [`tutti-plugin`](https://github.com/tutti-audio/tutti-plugin) crate,
//! which includes this one and can also scan for plugins and run them in a separate process.
//!
//! # Examples
//!
//! Load an instrument, make one *block* of audio (a short stretch, here 512 samples) and close it:
//!
//! ```no_run
//! use tutti_plugin_host::tutti_buffers::{ChannelCount, MaxBlock, PlanesMut};
//! use tutti_plugin_host::tutti_units::{SampleRate, Samples};
//! use tutti_plugin_host::{Host, Layout, MainThreadMarker, Output, Plugin, Process, Setup};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // Load the plugin.
//! let main_thread = MainThreadMarker::new().ok_or("not on the main thread")?;
//! let mut plugin = Plugin::load("Synth.clap", &Host::new("my app", "1.0"), main_thread).try_wait()?;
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
//! # The life of a plugin
//!
//! A plugin is first loaded, then activated to play:
//!
//! 1. [`Plugin::load`] loads the plugin. It is not playing yet.
//! 2. [`Plugin::activate`] prepares it for a sample rate and block size, and gives you two halves:
//!    a [`Controller`] for the main thread and a [`Processor`] for the audio thread.
//! 3. [`Processor::process`] makes audio, one block at a time.
//! 4. [`Controller::close`] takes both halves back and closes the plugin.
//!
//! [`Plugin::load`] and [opening the editor](Editor::open_in) return a [`Reply`], which an Audio
//! Unit fills later. The other calls return the answer.
//!
//! # Threads
//!
//! The *main thread* is the one your program starts on. Load a plugin there, and make every call
//! except the [`Processor`]'s there.
//!
//! The *audio thread* is the one your sound system calls to ask for audio. Give it the
//! [`Processor`]. Its calls never allocate, lock or wait; what a plugin does inside is its own.
//!
//! # Which type?
//!
//! A *port* is one audio or note input or output of a plugin, a *parameter* one of its knobs or
//! switches, and its *state* everything it needs to sound the same again. Its *editor* is its own
//! window.
//!
//! | Task | Where |
//! |---|---|
//! | Send notes and MIDI | [`Processor::push_event`] |
//! | Read the notes, note expressions, MIDI and SysEx a plugin sends | [`Output::events`] |
//! | Automate a parameter | [`Processor::push_param`] |
//! | Change a parameter from your app | [`Controller::set`] |
//! | Bypass a plugin | [`Controller::set_bypass`] |
//! | Save and restore the state | [`Controller::save`], [`Controller::restore`] |
//! | Load a preset a CLAP plugin or an Audio Unit finds itself | [`Controller::load_preset`] |
//! | Read and write VST 3's `.vstpreset` files (feature `vst3`) | the `vstpreset` module |
//! | Tell the plugin its track's name and colour | [`Controller::set_track`] |
//! | Switch a plugin to more outputs | [`Plugin::port_configs`], [`Plugin::select_port_config`] |
//! | Name the notes in your piano roll | [`Controller::note_names`] |
//! | Put the plugin's parameters on the knobs of a hardware controller | [`Controller::control_pages`] |
//! | Show in the plugin's window what is automated, and by which knob | [`Controller::show_automation`], [`Controller::show_mapping`] |
//! | List and choose the plugin's programs | [`Controller::programs`], [`Controller::set`] |
//! | Open a project with a plugin that replaces another | [`Plugin::compatible_param`] |
//! | Show the plugin's window | [`Controller::editor`] |
//! | Show a context menu the plugin asks for | [`Notice::MenuRequested`], [`Controller::run_menu_item`] |
//! | Add the plugin's entries to a menu of yours | [`Controller::menu_items`], [`Controller::run_menu_item`] |
//! | Find out what the plugin wants | [`Controller::take_notices`] |
//! | Keep your other tracks in time with a plugin that delays its audio | [`Controller::activation`] |
//!
//! # What your app has to do
//!
//! - **Use the main thread**, as [above](#threads).
//! - **Take the notices.** Call [`Controller::take_notices`] regularly. It is how a plugin asks for
//!   a restart or reports a knob your user turned.
//! - **Serve the run loop.** Plugins have timers that your main loop has to run. See [`RunLoop`].
//! - **Mind the working directory.** This crate never changes it, so a plugin that looks for files
//!   relative to it may not find them.
//! - **Stop the audio before closing.** Closing takes the [`Processor`] back, so stop your audio
//!   callback first.
//!
//! # Errors
//!
//! Calls return an [`Error`] with a [`kind`](Error::kind) to act on. If the format's own error is
//! the cause, it is the [`source`](std::error::Error::source). A call that takes a value and fails
//! gives the value back in a [`Failed`].
//!
//! On the audio thread, a failed block is a [`ProcessError`], and an event or change that is
//! refused comes back in a [`PushError`]. Neither allocates.
//!
//! # Platform-specific behavior
//!
//! - **Windows and macOS:** a plugin's window works only while your app runs the platform's event
//!   loop on the main thread.
//! - **Linux:** most plugins draw their window from the [`RunLoop`], so serve it.
//! - **Audio Units** exist on macOS only. Loading one and opening its view need the main run loop
//!   to turn, also in a command-line app.
//!
//! A plugin that crashes takes your app with it. An Audio Unit version 3 that runs in a process of
//! its own does not: its blocks then fail with [`Gone`](ErrorKind::Gone), and you get
//! [`RestartReasons::RELOAD`].
//!
//! # Crate features
//!
//! - `clap`, `vst3` and `au`: the plugin formats. All are off by default, and you need at least
//!   one. `au` is Audio Units, versions 2 and 3, and does nothing on other systems than macOS.
//! - `ara`: Audio Random Access, for plugins such as pitch editors that read a whole recording.
//!   Bind the plugin to a document right after loading it, before anything else.
//! - `serde`: saves and loads a plugin's state and the other plain types.
//!
//! # Limits
//!
//! Some things work only through the format's own plugin, which `Plugin::as_clap_mut`,
//! `Plugin::as_vst3_mut` and `Plugin::as_au_mut` give, and some not at all: see [`limits`].

#![forbid(unsafe_code)]
// A build without a format leaves unused what only that one needs; the build with all of them, on macOS, finds what
// nothing uses.
#![cfg_attr(
    not(all(
        feature = "clap",
        feature = "vst3",
        feature = "au",
        target_os = "macos"
    )),
    allow(dead_code)
)]

#[cfg(not(any(
    feature = "clap",
    feature = "vst3",
    all(feature = "au", target_os = "macos")
)))]
compile_error!(
    "tutti-plugin-host needs at least one plugin format: enable the `clap` or the `vst3` feature, or `au` on macOS"
);

mod activate;
#[cfg(feature = "ara")]
mod ara;
#[cfg(not(feature = "ara"))]
#[path = "no_ara.rs"]
mod ara;
#[cfg(all(feature = "au", target_os = "macos"))]
mod au;
mod audio_unit_process;
mod automation;
mod bypass;
#[cfg(feature = "clap")]
mod clap;
mod control_pages;
mod controller;
mod convert;
#[cfg(any(test, all(feature = "au", target_os = "macos")))]
mod echo;
mod editor;
mod edits;
mod error_map;
mod format;
mod input;
pub mod limits;
mod menu;
#[cfg(any(test, all(feature = "au", target_os = "macos")))]
mod midi_out;
mod note_names;
mod note_table;
mod notices;
mod open_gestures;
mod param_receiver;
mod param_sender;
mod params;
mod pedals;
mod plugin;
mod port_configs;
mod presets;
mod processor;
mod programs;
mod replacement;
mod reply;
mod reports;
pub use reply::then_on_this_thread;
mod run_loop;
mod state;
mod track;
#[cfg(feature = "vst3")]
mod vst3;
#[cfg(feature = "vst3")]
pub mod vstpreset;

pub use audio_unit_process::AudioUnitProcess;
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
#[cfg(all(feature = "au", target_os = "macos"))]
pub use tutti_au;
pub use tutti_buffers;
#[cfg(feature = "clap")]
pub use tutti_clap;
pub use tutti_events;
pub use tutti_events::Timed;
pub use tutti_midi1;
pub use tutti_music;
pub use tutti_param;
pub use tutti_plugin_db;
pub use tutti_plugin_types;
pub use tutti_plugin_types::{
    Accepts, Activation, AudioPort, AutomationState, Capacity, Closed, ControlMapping, ControlPage,
    ControlPageId, ControllerCounts, Deactivated, Direction, EditKind, EditorSize, Error,
    ErrorKind, Event, EventPort, Exit, ExitCause, Expression, Failed, Host, InstanceId, Layout,
    LayoutError, LogSeverity, MAX_SYSEX_BYTES, MenuAction, MenuItem, MenuPosition, MenuRequest,
    MidiAccepts, NoteId, NoteName, Notice, Notify, OutEvent, OutEvents, OutNoteId, OutOfRange,
    Output, ParamAccepts, ParamChange, ParamFlags, ParamId, ParamInfo, ParamInfoError,
    ParamModulation, ParamRange, PluginLog, PluginSource, PortAccepts, PortConfig, PortConfigId,
    PortRole, Ports, PresetLocation, Process, ProcessError, ProcessMode, ProcessStatus,
    ProcessorCounts, Program, ProgramList, PushError, PushErrorKind, RangeError, Reply, Report,
    RestartReasons, Setup, State, StatePurpose, TrackInfo, Transport, TryFromOutEventError,
    TryWaitError, ValueMark, WaitTimeoutError,
};
pub use tutti_plugin_types::{bitflags, dpi, rgb};
pub use tutti_rt_main_thread::MainThreadMarker;
pub use tutti_units;
#[cfg(feature = "vst3")]
pub use tutti_vst3;
pub use web_time;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
