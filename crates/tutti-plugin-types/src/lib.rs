//! The values a plugin host and its out-of-process twin exchange.
//!
//! The crate holds values only: no format binding, no file system, no process, no thread and no `unsafe`. Every
//! value is `Send + Sync`, and with the `serde` feature it is `Serialize` and `Deserialize`; the app picks the
//! format. The two exceptions are a block's buffers: [`Process`] borrows the app's audio, and [`Output`] is a list of
//! fixed room, whose contents are values. The layer assumes no graph, session or executor.
//!
//! An event's place in a block is a `tutti_events::Timed` around it, so a list of them is read as
//! `tutti_events::Events`.
//!
//! - [`Error`] and [`ErrorKind`]: what a plugin call refused, and why.
//! - [`InstanceId`]: names one loaded plugin instance.
//! - [`Ports`], [`AudioPort`], [`EventPort`] and [`Layout`]: what ports a plugin declares and which are active.
//! - [`Setup`], [`Capacity`] and [`Activation`]: what a plugin is activated with and what it reports then.
//! - [`ParamInfo`] and [`ParamFlags`]: what a plugin says of one parameter. A parameter's id and range are
//!   [`tutti_param::ParamId`] and [`tutti_param::ParamRange`], which the public API exposes and this crate re-exports.
//! - [`Event`], [`Expression`] and [`NoteId`]: what a plugin is given in a block.
//! - [`ParamChange`]: one step of a parameter's value.
//! - [`ParamModulation`]: an offset a plugin adds to a parameter's value.
//! - [`OutEvent`] and [`OutNoteId`]: what a plugin writes in a block.
//! - [`Process`] and [`Output`]: the block a processor is handed, and where what the plugin writes goes.
//! - [`Transport`]: where the app's timeline is at a block.
//! - [`Notice`], [`EditKind`] and [`RestartReasons`]: what a plugin tells its host.
//! - [`State`]: a plugin's saved state.
//! - [`Closed`], with [`PluginLog`] and [`LogSeverity`]: what closing a plugin answers.
//! - [`Failed`]: a call that consumed a value and did not happen: the value, and why.
//! - [`ProcessorCounts`] and [`ControllerCounts`]: what a host counted on each side.
//! - [`EditorSize`]: the size of a plugin's window, in [`dpi`]'s types.

#![forbid(unsafe_code)]

mod activation;
mod block;
mod closed;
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
mod note;
mod notice;
mod param;
mod ports;
mod process_error;
mod push;
mod setup;
mod source;
mod state;
mod transport;

pub use activation::Activation;
pub use block::{Output, Process};
pub use closed::{Closed, LogSeverity, PluginLog};
pub use counts::{ControllerCounts, ProcessorCounts};
pub use deactivated::Deactivated;
pub use dpi;
pub use editor::EditorSize;
pub use error::{Error, ErrorKind};
pub use event::{Event, OutEvent, ParamChange, ParamModulation};
pub use expression::Expression;
pub use failed::Failed;
pub use flags::ParamFlags;
pub use host::{Host, Wake};
pub use instance::InstanceId;
pub use note::{NoteId, OutNoteId};
pub use notice::{EditKind, Notice, RestartReasons};
pub use param::{ParamInfo, ParamInfoError};
pub use ports::{AudioPort, Direction, EventPort, Layout, LayoutError, Ports, Role};
pub use process_error::ProcessError;
pub use push::{PushError, PushErrorKind};
pub use setup::{Capacity, ProcessMode, Setup};
pub use source::PluginSource;
pub use state::State;
pub use transport::Transport;
pub use tutti_param::{OutOfRange, ParamId, ParamRange, RangeError};
