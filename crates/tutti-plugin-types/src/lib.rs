//! The types that describe a plugin and what your app exchanges with it: events, parameters,
//! ports, settings and errors.
//!
//! A *plugin* is an instrument or effect that your app loads, and the app that loads it is its
//! *host*. These types are the same for CLAP, VST 3 and Audio Units. Nothing here loads a plugin,
//! touches a file or starts a thread.
//!
//! Most apps should use the [`tutti-plugin`](https://github.com/tutti-audio/tutti-plugin) crate,
//! which includes these types.
//!
//! # Examples
//!
//! A *parameter* is a knob or switch of the plugin. Describe one, and say how to set it:
//!
//! ```
//! use tutti_plugin_types::{ParamChange, ParamFlags, ParamId, ParamInfo, ParamRange};
//! use tutti_units::Normalized;
//!
//! // A gain in decibels, from -12 to 0. A host reads this from the plugin.
//! let gain = ParamInfo::new(
//!     ParamId::new(7),
//!     "Gain",
//!     Vec::new(),
//!     ParamRange::new(-12.0..=0.0)?,
//!     -6.0,
//!     ParamFlags::AUTOMATABLE,
//! )?;
//!
//! // Values you set go from 0 to 1. A quarter of the way up is -9 dB.
//! let quarter = Normalized::new(0.25).unwrap();
//! assert_eq!(gain.range().unnormalize(quarter), -9.0);
//! let change = ParamChange { id: gain.id(), value: quarter };
//! # let _ = change;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which type?
//!
//! ## Loading and activating
//!
//! - [`Host`] describes your app, and [`PluginSource`] says which plugin to load.
//! - A [`Reply`] is an answer that comes later: a future, or something you wait for.
//! - [`InstanceId`] names a loaded one.
//! - [`Ports`] lists the audio and event inputs and outputs a plugin has. [`Layout`] says which to
//!   use.
//! - [`Setup`] adds the sample rate and the block size. A *block* is the stretch of audio a plugin
//!   processes at once.
//! - [`Activation`] is what the plugin reports back, and [`Accepts`] what it takes of what you
//!   push.
//! - A [`PortConfig`] is a set of audio ports the plugin offers ready-made.
//!
//! ## Playing
//!
//! - [`Process`] is one block of audio, and [`Transport`] the playback position.
//! - [`Event`] is a note or MIDI message for the plugin.
//! - [`Output`] is what it sends back. [`Event::try_from`] turns that into events for another
//!   plugin, or says why not with a [`TryFromOutEventError`].
//! - [`ProcessStatus`] says whether the plugin needs more blocks.
//! - [`ParamInfo`] describes a parameter, [`ParamChange`] sets it and [`ParamModulation`]
//!   modulates it.
//!
//! To say when in a block something happens, events are wrapped in a [`tutti_events::Timed`].
//!
//! ## Talking to the plugin and the app
//!
//! - A [`Notice`] is something the plugin tells your app.
//! - [`TrackInfo`] is the name and colour of the track it is on.
//! - A [`NoteName`] is what it calls a note, and a [`ProgramList`] the programs you can choose.
//! - A [`PresetLocation`] says where a preset is that the plugin loads itself.
//! - A [`MenuItem`] is an item of its context menu, which a [`MenuRequest`] asks you to show.
//! - A [`ControlPage`] is the parameters it puts on the knobs of a hardware controller together.
//!   [`AutomationState`] and [`ControlMapping`] are what it shows of a parameter in its window.
//!
//! ## Saving and ending
//!
//! - [`State`] is a plugin's saved state.
//! - [`Deactivated`] and [`Closed`] hold what was left over.
//!
//! ## Problems
//!
//! - [`Error`], with its [`ErrorKind`], is why a call failed.
//! - [`ProcessError`] is why a block failed, on the audio thread.
//! - [`PushError`] and [`Failed`] give back what you passed in.
//! - [`ProcessorCounts`] and [`ControllerCounts`] count what was lost.
//!
//! The crates whose types appear here, such as [`tutti_units`] and [`tutti_midi1`], are
//! re-exported.
//!
//! # Features
//!
//! `serde` (off by default) lets you save and load the types that hold plain data, such as
//! [`State`], [`Setup`], [`Ports`] and [`Notice`], in any format you like.

#![forbid(unsafe_code)]

mod accepts;
mod activation;
mod automation;
mod block;
/// Shared by this repository's host, server and client. Not part of the public API.
#[doc(hidden)]
pub mod block_stop;
mod closed;
mod control_page;
mod counts;
mod deactivated;
mod editor;
mod error;
mod event;
mod expression;
mod failed;
mod flags;
/// Shared by this repository's host and server. Not part of the public API.
#[doc(hidden)]
pub mod gesture_ends;
mod host;
pub mod hosting;
mod instance;
mod last_chosen;
mod menu;
mod note;
mod note_name;
mod notice;
mod param;
mod port_config;
mod ports;
mod preset;
mod process_error;
mod program;
mod push;
mod reply;
mod report;
mod setup;
mod source;
mod state;
mod track;
mod transport;
/// Shared by this repository's host, server and client. Not part of the public API.
#[doc(hidden)]
pub mod turn_table;

pub use accepts::{Accepts, MidiAccepts, ParamAccepts, PortAccepts};
pub use activation::Activation;
pub use automation::{AutomationState, ControlMapping};
// The crates whose types the public API has, so an app names them without pinning their revisions itself.
pub use bitflags;
pub use block::{OutEvents, Output, Process, ProcessStatus};
pub use closed::{Closed, LogSeverity, PluginLog};
pub use control_page::{ControlPage, ControlPageId};
pub use counts::{ControllerCounts, ProcessorCounts};
pub use deactivated::Deactivated;
pub use dpi;
pub use editor::EditorSize;
pub use error::{Error, ErrorKind};
pub use event::{Event, OutEvent, ParamChange, ParamModulation, TryFromOutEventError};
pub use expression::Expression;
pub use failed::Failed;
pub use flags::ParamFlags;
pub use host::{Host, Notify};
pub use instance::InstanceId;
pub use menu::{MenuAction, MenuItem, MenuPosition, MenuRequest};
pub use note::{NoteId, OutNoteId};
pub use note_name::NoteName;
pub use notice::{EditKind, Notice, Notices, RestartReasons};
pub use param::{ParamInfo, ParamInfoError};
pub use port_config::{PortConfig, PortConfigId};
pub use ports::{
    AudioPort, Direction, EventPort, Layout, LayoutError, MAX_AUDIO_PORTS, PortRole, Ports,
};
pub use preset::PresetLocation;
pub use process_error::ProcessError;
pub use program::{Program, ProgramList};
pub use push::{PushError, PushErrorKind, check_place};
pub use reply::{Reply, TryWaitError, WaitTimeoutError};
pub use report::{Exit, ExitCause, Report, ValueMark};
pub use rgb;
pub use setup::{Capacity, MAX_SYSEX_BYTES, ProcessMode, Setup};
pub use source::PluginSource;
pub use state::{State, StatePurpose};
pub use track::TrackInfo;
pub use transport::Transport;
pub use tutti_buffers;
pub use tutti_events;
pub use tutti_midi1;
pub use tutti_music;
pub use tutti_param;
pub use tutti_param::{OutOfRange, ParamId, ParamRange, RangeError};
pub use tutti_plugin_db;
pub use tutti_units;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
