//! The database's tests: plain values in, plain values out; no file system and no process.

mod apply;
mod diff;
mod fingerprint;
mod ids;
mod preferred;
mod records;
#[cfg(feature = "serde")]
mod serde;
mod support;
mod threads;
