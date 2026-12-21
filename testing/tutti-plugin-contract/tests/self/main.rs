//! The harness holds a wrong expectation to account: a case that fails, a gap that closed, a gap with the wrong text
//! and a gap list of the wrong length each make the run fail.

#![cfg(any(feature = "clap", feature = "vst3"))]

mod gaps;
