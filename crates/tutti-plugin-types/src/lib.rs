//! The values a plugin host and its out-of-process twin exchange.
//!
//! The crate holds values only: no format binding, no file system, no process, no thread and no `unsafe`. Every
//! value is `Send + Sync`, and with the `serde` feature it is `Serialize` and `Deserialize`; the app picks the
//! format. The layer assumes no graph, session or executor.
//!
//! - [`Error`] and [`ErrorKind`]: what a plugin call refused, and why.
//! - [`InstanceId`]: names one loaded plugin instance.
//! - [`ParamInfo`] and [`ParamFlags`]: what a plugin says of one parameter. Its id and range are
//!   [`tutti_param::ParamId`] and [`tutti_param::ParamRange`], which the public API exposes and this crate re-exports.

#![forbid(unsafe_code)]

mod error;
mod flags;
mod instance;
mod param;

pub use error::{Error, ErrorKind};
pub use flags::ParamFlags;
pub use instance::InstanceId;
pub use param::{ParamInfo, ParamInfoError};
pub use tutti_param::{OutOfRange, ParamId, ParamRange, RangeError};
