//! The values a plugin host and its out-of-process twin exchange.
//!
//! The crate holds values only: no format binding, no file system, no process, no thread and no `unsafe`. Every
//! value is `Send + Sync`, and with the `serde` feature it is `Serialize` and `Deserialize`; the app picks the
//! format. The layer assumes no graph, session or executor.
//!
//! - [`Error`] and [`ErrorKind`]: what a plugin call refused, and why.
//! - [`InstanceId`]: names one loaded plugin instance.

#![forbid(unsafe_code)]

mod error;
mod instance;

pub use error::{Error, ErrorKind};
pub use instance::InstanceId;
