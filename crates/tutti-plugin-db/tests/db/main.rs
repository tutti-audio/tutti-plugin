//! The database's tests: plain values in, plain values out; no file system and no process.

mod diff;
mod fingerprint;
mod ids;
mod insert;
mod preferred;
mod records;
mod registered;
mod role;
#[cfg(feature = "serde")]
mod serde;
mod support;
mod threads;
