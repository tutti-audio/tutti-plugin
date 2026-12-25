//! The types that describe a plugin and what your app exchanges with it: events, parameters, ports, settings and
//! errors.
//!
//! Most apps should use the [`tutti-plugin`](https://github.com/tutti-audio/tutti-plugin) crate, which includes these
//! types.
//!
//! # Overview
//!
//! - **Loading:** [`Host`] describes your app, [`PluginSource`] says which plugin to load, and [`InstanceId`] names a
//!   loaded one.
//! - **Activating:** [`Ports`] lists what a plugin has, [`Layout`] says which ports to use, and [`Setup`] adds the
//!   sample rate and block size. [`Activation`] is what the plugin reports back, and [`Accepts`] what it takes of what
//!   is pushed to it. A [`PortConfig`] is a set of audio ports the plugin offers ready-made, which you select by its
//!   [`PortConfigId`].
//! - **Playing:** [`Process`] is one block of audio, [`Event`] a note or MIDI message for the plugin, and [`Output`]
//!   what the plugin sends back, which [`Event::try_from`] turns into events for another one, unless it says a
//!   [`TryFromOutEventError`]. [`ProcessStatus`] says whether it needs more blocks. [`Transport`] tells the plugin
//!   where the playback position is.
//! - **Parameters:** [`ParamInfo`] describes one, [`ParamChange`] sets it and [`ParamModulation`] modulates it.
//! - **Talking to the app:** a [`Notice`] is something the plugin tells your app.
//! - **Talking to the plugin:** [`TrackInfo`] is the name and colour of the track it is on, a [`NoteName`] is what it
//!   calls a note, a [`ProgramList`] is the programs you can choose among, a [`PresetLocation`] says where a preset is
//!   that the plugin loads itself, and a [`MenuItem`] is an item of its context menu, which a [`MenuRequest`] asks you
//!   to show.
//! - **Hardware controllers:** a [`ControlPage`] is the parameters the plugin puts on the knobs together. An
//!   [`AutomationState`] and a [`ControlMapping`] are what the plugin shows of a parameter in its window: what your app
//!   does with its automation, and which knob changes it.
//! - **Saving:** [`State`] is a plugin's saved state.
//! - **Ending:** [`Deactivated`] and [`Closed`] hold what was left over.
//! - **Problems:** [`Error`] with its [`ErrorKind`], [`ProcessError`] on the audio thread, and [`PushError`] and
//!   [`Failed`], which give back what you passed in. [`ProcessorCounts`] and [`ControllerCounts`] count what was lost.
//!
//! To say when in a block something happens, events are wrapped in a [`tutti_events::Timed`].
//!
//! The crates whose types appear here, such as [`tutti_units`] and [`tutti_midi1`], are re-exported.
//!
//! # Features
//!
//! `serde` (off by default) lets you save and load the types that hold plain data, such as [`State`], [`Setup`],
//! [`Ports`] and [`Notice`], in any format you like.

#![forbid(unsafe_code)]

mod accepts;
mod activation;
mod automation;
mod block;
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
mod host;
mod instance;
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
mod setup;
mod source;
mod state;
mod track;
mod transport;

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
pub use reply::TryRecvError;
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
