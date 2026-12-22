//! The host's contract: the same cases against every plugin format, over the one witness plugin
//! (`testing/tutti-shared-plugin`), which is configured only through its state and read back through the transcript it
//! saves. One VST 3 case also opens `tutti-vst3-test-plugin`'s library, for a plugin that is one object, which the
//! witness is not.
//!
//! The pieces:
//!
//! - `Rig` builds what a host needs for each format that is on: a copy of the witness's library under the name the
//!   format expects, and its path.
//! - A case calls the host's own API (`Load`, `Plugin`). The out-of-process twin's piece adds the trait that lets the
//!   same cases run against it, when there is a second host to abstract over.
//! - `cases` is the case list and `spec` holds the figures a case expects, one per format where the formats
//!   differ. A figure is written here from the specs, never read from the plugin.
//! - A case a format cannot pass is a `Gap`: it must fail with the stated text. `ratchet` holds a format's gap list to its count, so a gap cannot be added, or closed, unnoticed (`gaps = N` only shrinks).
//!
//! ARA has its own test binary, `tests/ara`, behind the feature `ara`: it opens the ARA test plugin's shells in place
//! of the witness.
//!
//! With no format feature on the crate is empty: there is nothing to run a case against.
#![cfg(any(feature = "clap", feature = "vst3"))]
#![forbid(unsafe_code)]

mod bind_point;
mod cases;
mod choke;
mod editor;
mod edits;
mod events;
mod expression;
mod flush;
#[cfg(feature = "vst3")]
mod follow;
mod format;
mod harness;
mod lifecycle;
#[cfg(feature = "vst3")]
mod midi_mapping;
mod modulation;
mod notices;
mod output;
mod params;
mod ports;
mod process;
mod rig;
mod run_loop;
pub mod spec;
mod state;
mod transport;
mod ump;
mod values;

pub use cases::{Case, Ctx, cases};
pub use format::Format;
pub use harness::{Gap, check_case, ratchet};
pub use rig::Rig;
