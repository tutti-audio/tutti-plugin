//! The values a plugin host and its out-of-process twin exchange.
//!
//! The crate holds values only: no format binding, no file system, no process, no thread and no `unsafe`. Every
//! value is `Send + Sync`, and with the `serde` feature it is `Serialize` and `Deserialize`; the app picks the
//! format. The layer assumes no graph, session or executor.
//!
//! - [`Error`] and [`ErrorKind`]: what a plugin call refused, and why.
//! - [`InstanceId`]: names one loaded plugin instance.
//! - [`Ports`], [`AudioPort`], [`EventPort`] and [`Layout`]: what ports a plugin declares and which are active.
//! - [`Setup`], [`Capacity`] and [`Activation`]: what a plugin is activated with and what it reports then.
//! - [`ParamInfo`] and [`ParamFlags`]: what a plugin says of one parameter; [`Params`] is the list with what was
//!   skipped.
//!   A parameter's id and range are
//!   [`tutti_param::ParamId`] and [`tutti_param::ParamRange`], which the public API exposes and this crate re-exports.

#![forbid(unsafe_code)]

mod activation;
mod error;
mod flags;
mod instance;
mod param;
mod ports;
mod setup;

pub use activation::Activation;
pub use error::{Error, ErrorKind};
pub use flags::ParamFlags;
pub use instance::InstanceId;
pub use param::{ParamInfo, ParamInfoError, Params, SkippedParam};
pub use ports::{AudioPort, Direction, EventPort, Layout, LayoutError, Ports, Role};
pub use setup::{Capacity, ProcessMode, Setup};
pub use tutti_param::{OutOfRange, ParamId, ParamRange, RangeError};
