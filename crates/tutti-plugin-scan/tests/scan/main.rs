//! The scanner's tests: decisions over constructed values, so no process and no clock is involved. The sentinel's
//! tests (files in a temporary directory) join them under the `sentinel` feature.

#[cfg(any(feature = "clap", feature = "vst3"))]
mod describe;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod find;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod fingerprint;
mod outcome;
mod role;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod roots;
mod scan_job;
#[cfg(feature = "sentinel")]
mod sentinel;
mod support;
mod threads;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod tree;
