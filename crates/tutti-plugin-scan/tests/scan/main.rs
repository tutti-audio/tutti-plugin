//! The scanner's tests: decisions over constructed values, so no process and no clock is involved. The sentinel's
//! tests (files in a temporary directory) join them under the `sentinel` feature.

mod outcome;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod plugin_files;
mod role;
mod scan_job;
#[cfg(feature = "sentinel")]
mod sentinel;
mod support;
mod threads;
