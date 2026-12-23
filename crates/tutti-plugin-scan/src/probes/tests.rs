//! The children over real processes: the binary cargo builds, the format bindings' test plugins and the fault
//! plugin, in trees and sentinel directories built per test.
//!
//! The libraries are the `cdylib`s of `tutti-clap-test-plugin`, `tutti-vst3-test-plugin` and `tutti-fault-plugin`,
//! which cargo builds on request (`cargo build -p tutti-clap-test-plugin -p tutti-vst3-test-plugin -p
//! tutti-fault-plugin --all-targets`) and not for a dev-dependency; a missing one fails the tests. The child is the
//! package's binary, which cargo builds with the integration tests.

mod cancel;
mod child_setup;
mod confirmation;
mod faults;
mod iterator;
mod limits;
mod parallel;
mod persistence;
mod result_wins;
pub(crate) mod support;
mod threads;
mod usage;
