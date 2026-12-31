//! The host's contract: the same cases against every plugin format, over the one test plugin
//! (`testing/tutti-shared-plugin`), which is configured only through its state and read back through the transcript it
//! saves. One VST 3 case also opens `tutti-vst3-test-plugin`'s library, for a plugin that is one object, which the
//! test plugin is not.
//!
//! The pieces:
//!
//! - `PluginFiles` builds what a host needs for each format: a copy of the test plugin's library
//!   under the name the format expects, and its path.
//! - A case calls the host's own API, through the wrappers of the `hosting` module, so that it runs against the plugin in
//!   this process or in a server (`tutti-plugin-client`). The modules in `server_cases` run in both; a case of theirs
//!   that cannot run against a server is in `server_skips` with why.
//! - `cases` is the case list and `spec` holds the figures a case expects, one per format where the formats
//!   differ. A figure is written here from the specs, never read from the plugin.
//! - A case a format cannot pass is a `Gap`: it must fail with the stated text. `ratchet` holds a format's gap list to its count, so a gap cannot be added, or closed, unnoticed (`gaps = N` only shrinks).
//!
//! The editor in a server has cases of its own (`server_editor_cases`), each with a `Screen`: on X11 a display no
//! other case sees, an `Xvfb` that has to be on `PATH`.
//!
//! ARA has its own test binary, `tests/ara`: it opens the ARA test plugin's shells in place of the test plugin.
//!
//! The crate has no features: it builds the host with every format and ARA.
#![deny(unsafe_code)]

#[cfg_attr(target_os = "macos", path = "au/macos.rs")]
#[cfg_attr(not(target_os = "macos"), path = "au/absent.rs")]
#[allow(unsafe_code, reason = "the OS calls of an Audio Unit's host")]
mod au;
mod automation;
mod bind_point;
mod bypass;
mod cases;
mod choke;
mod control_pages;
mod editor;
mod edits;
mod events;
mod expression;
mod flush;
mod follow;
mod format;
mod harness;
mod hosting;
mod ids;
mod lifecycle;
mod loads;
mod menus;
mod midi_mapping;
mod modulation;
mod note_names;
mod notices;
#[allow(unsafe_code, reason = "the OS calls, which are all in this module")]
mod os;
mod output;
mod params;
mod plugin_files;
mod port_configs;
mod ports;
mod presets;
mod process;
mod programs;
mod replacement;
mod run_loop;
mod server;
pub mod spec;
mod state;
mod track;
mod transport;
mod ump;
mod values;
mod vstpreset;

pub use cases::{Case, CaseContext, cases};
pub use editor::served::{EditorCase, Screen, server_editor_cases};
pub use format::Format;
pub use harness::{Gap, check_case, ratchet};
pub use hosting::{Hosting, load_in_process, register_audio_units};
pub use plugin_files::PluginFiles;
pub use server::{server_cases, server_skips};
