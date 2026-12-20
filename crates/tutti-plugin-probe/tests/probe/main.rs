//! The probe over real processes: the child binary cargo builds, the format bindings' test plugins and the fault
//! plugin, in trees and sentinel directories built per test.
//!
//! The libraries are the `cdylib`s of `tutti-clap-test-plugin`, `tutti-vst3-test-plugin` and `tutti-fault-plugin`,
//! which cargo builds on request (`cargo build -p tutti-clap-test-plugin -p tutti-vst3-test-plugin -p
//! tutti-fault-plugin --all-targets`) and not for a dev-dependency; a missing one fails the tests. Without a format
//! feature the child opens no module, and only the tests that need none run.

#[cfg_attr(
    not(any(feature = "clap", feature = "vst3")),
    expect(
        dead_code,
        reason = "the helpers of the tests that open a plugin's module"
    )
)]
mod support;

mod child_setup;
mod iterator;
mod no_format;
mod threads;

#[cfg(any(feature = "clap", feature = "vst3"))]
mod cancel;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod confirmation;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod faults;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod limits;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod parallel;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod persistence;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod result_wins;
#[cfg(any(feature = "clap", feature = "vst3"))]
mod usage;
