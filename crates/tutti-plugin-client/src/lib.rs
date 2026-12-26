//! Runs plugins in a separate process, so that a plugin that crashes or hangs does not take your
//! app with it.
//!
//! Most apps should use the [`tutti-plugin`](https://github.com/tutti-audio/tutti-plugin) crate,
//! which includes this one. It also turns your own app into the server program, so you do not have
//! to ship a second one.
//!
//! # Overview
//!
//! 1. [`Server::spawn`] starts the other process.
//! 2. [`Server::load`] loads a [`Plugin`] in it.
//! 3. [`Plugin::activate`] prepares the plugin to play, and gives you a [`Controller`] for the main
//!    thread and a [`Processor`] for the audio thread.
//! 4. [`Processor::send`] and [`Processor::recv_deadline`] make audio, one block at a time.
//!
//! Whatever has to be answered by the other process returns a [`Reply`], which you can wait for or
//! check later.
//!
//! ```no_run
//! use std::time::Duration;
//!
//! use tutti_plugin_client::Server;
//! use tutti_plugin_client::Host;
//!
//! # fn run(program: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
//! let timeout = Duration::from_secs(10);
//! let server = Server::spawn(program, timeout)?;
//!
//! let host = Host::new("my app", "1.0");
//! let mut plugin = server.load("Synth.clap", &host).recv_timeout(timeout)?;
//! let ports = plugin.ports().recv_timeout(timeout)?;
//! println!("{} audio outputs", ports.audio_outputs.len());
//!
//! plugin.close().recv_timeout(timeout)?;
//! # Ok(())
//! # }
//! ```
//!
//! # When a server ends
//!
//! After a crash, every unanswered [`Reply`] fails with [`ErrorKind::Gone`], and so does everything
//! new you ask of the server, including [`Processor::send`]. Calls that your app's side answers by
//! itself, such as [`Controller::set`], still work but have no effect. Nothing restarts by itself.
//! To recover, start a new server, load the plugin again and restore the last [`State`] you saved.
//!
//! A server also ends when you have dropped the [`Server`], its [`Plugin`]s, their [`Controller`]s
//! and every [`Reply`]. The process is then killed, together with anything a plugin started. A
//! [`Processor`] does not keep the server running.
//!
//! A server protects your app from crashes, not from malicious plugins: it has all the rights of
//! your user.
//!
//! # Limits
//!
//! A plugin in a server is reached only through the methods here, which are the ones every format
//! has. See [`limits`].
//!
//! # What can wait
//!
//! Only [`Server::spawn`], the `recv` methods of a [`Reply`] and [`Processor::recv_deadline`] wait
//! for the server. Everything else returns at once, with two exceptions:
//!
//! - Dropping the last handle of a server waits for the host's notify function, if that is running.
//!   The function must not wait for the thread that drops it.
//! - On Windows, an editor [inside your own window](Editor::open_in) ties your window's thread to
//!   the plugin's.
//!
//! # Audio on macOS
//!
//! On macOS, call `Server::set_workgroup` with the workgroup of your app's audio device after you
//! start a server, and again when the device changes. macOS then schedules the server's audio
//! threads together with your app's. Without it they can run late, and the audio drops out although
//! the computer is not busy.
//!
//! # The server program
//!
//! The program has to call `tutti_plugin_server::run`, and must be built from the same source
//! revision as this crate. Only the version number is checked.
//!
//! # Threads
//!
//! Each server uses three threads in your app: `tp-server-read` receives answers and runs the
//! notify function, `tp-server-write` sends requests, and `tp-server-wait` waits for the process to
//! end.
//!
//! # Features
//!
//! - `ara` (off by default): [ARA](https://github.com/Celemony/ARA_SDK), for plugins such as pitch
//!   editors that read a whole recording. See the `ara` module, which appears with it.

#![forbid(unsafe_code)]

mod activation;
mod answer;
#[cfg(feature = "ara")]
pub mod ara;
mod connection;
mod editor;
mod gestures;
mod group;
pub mod limits;
mod notice_tracker;
mod plugin;
mod processor;
mod reply;
mod server;
mod values;
#[cfg(target_os = "macos")]
mod workgroup;

pub use activation::{Activate, Close, Controller, Deactivate};
pub use editor::Editor;
pub use plugin::Plugin;
pub use processor::Processor;
pub use reply::{RecvTimeoutError, Reply};
pub use server::Server;
// The crates whose types the public API has, so an app names them without pinning their revisions itself.
pub use raw_window_handle;
#[cfg(feature = "ara")]
pub use tutti_ara;
pub use tutti_buffers;
pub use tutti_events;
pub use tutti_events::Timed;
#[cfg(target_os = "macos")]
pub use tutti_ipc_workgroup::Workgroup;
pub use tutti_midi1;
pub use tutti_music;
pub use tutti_param;
pub use tutti_plugin_db;
pub use tutti_plugin_types;
pub use tutti_plugin_types::{
    Accepts, Activation, AudioPort, AutomationState, Capacity, Closed, ControlMapping, ControlPage,
    ControlPageId, ControllerCounts, Deactivated, Direction, EditKind, EditorSize, Error,
    ErrorKind, Event, EventPort, Expression, Failed, Host, InstanceId, Layout, LayoutError,
    LogSeverity, MAX_SYSEX_BYTES, MenuAction, MenuItem, MenuPosition, MenuRequest, MidiAccepts,
    NoteId, NoteName, Notice, Notify, OutEvent, OutEvents, OutNoteId, OutOfRange, Output,
    ParamAccepts, ParamChange, ParamFlags, ParamId, ParamInfo, ParamInfoError, ParamModulation,
    ParamRange, PluginLog, PluginSource, PortAccepts, PortConfig, PortConfigId, PortRole, Ports,
    PresetLocation, Process, ProcessError, ProcessMode, ProcessStatus, ProcessorCounts, Program,
    ProgramList, PushError, PushErrorKind, RangeError, RestartReasons, Setup, State, StatePurpose,
    TrackInfo, Transport, TryFromOutEventError, TryRecvError,
};
pub use tutti_plugin_types::{bitflags, dpi, rgb};
pub use tutti_units;

// The handles go where the app's threads do.
const _: () = {
    const fn send<T: Send>() {}
    send::<Server>();
    send::<Plugin>();
    send::<Reply<Plugin>>();
    send::<Controller>();
    send::<Processor<f32>>();
    send::<Processor<f64>>();
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
