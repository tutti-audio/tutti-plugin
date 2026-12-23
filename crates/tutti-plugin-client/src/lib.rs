//! Using plugins that run in a server process, so that a crash or a hang in a plugin ends that process and not the app.
//!
//! It is not a security sandbox: the server has the user's rights. The server is `tutti-plugin-server`, built from the
//! same revision as this crate; it runs `tutti-plugin-host`, and this crate offers the host's calls over a channel to
//! it. No format binding is linked here, so the app's process never loads plugin code.
//!
//! - [`Server`]: one server process. [`Server::spawn`] starts it, [`Server::load`] loads a plugin in it, as often as
//!   the app likes: the plugins of one server end together. [`Server::kill`] and [`Server::exit`].
//! - [`Plugin`]: a loaded, inactive plugin. [`Plugin::activate`] gives the in-process host's two halves of an active
//!   one: a [`Controller`] for the main thread and a [`Processor`] for the audio thread.
//! - [`Editor`]: a plugin's own window, which the server makes and runs, or puts inside a window of the app's (X11 and
//!   Windows).
//! - [`Reply`]: what asks the server returns one at once, the receiving end of one answer.
//! - [`Host`]: who is hosting, and the wake that runs when an answer or a notice has arrived.
//!
//! Every error is an [`Error`]. A server that has ended answers [`ErrorKind::Gone`] to everything, the [`Reply`]s that
//! were open at once. Nothing restarts by itself: the app spawns a server, loads, and restores the last [`State`] it
//! saved.
//!
//! # What blocks
//!
//! [`Server::spawn`] and the waits of a [`Reply`], each up to a limit the caller gives ([`Reply::recv`] has none), and
//! [`Processor::recv_deadline`], up to the caller's deadline. No other call waits for the server, and no drop waits for
//! a hung one. An editor [inside a window of the app's](Editor::open_in) adds one thing: on Windows the server's calls
//! can wait for the thread that runs that window, and can hold it up.
//!
//! # The audio thread
//!
//! An activation's blocks go through shared memory of their own, made when the plugin is activated, to a thread of
//! their own in the server. [`Processor`]'s methods allocate nothing, lock nothing and never touch the channel.
//!
//! # Threads
//!
//! Each [`Server`] has three threads of its own: `tp-server-read` completes replies, stores notices and runs the wake,
//! `tp-server-write` does the writes that can block, and `tp-server-wait` waits for the process to exit.
//!
//! # Handles
//!
//! A [`Server`], its [`Plugin`]s, their [`Controller`]s and the [`Reply`]s each keep the server running. When the last
//! of them is dropped the server process is killed, with what it started. A [`Processor`] does not keep it: once the
//! server ends it answers [`ErrorKind::Gone`].
//!
//! ```no_run
//! use std::time::Duration;
//! use tutti_plugin_client::tutti_plugin_db::{ClapId, PluginId};
//! use tutti_plugin_client::{Error, Host, Server, ServerOptions, default_server_path};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let limit = Duration::from_secs(10);
//! let server = Server::spawn(ServerOptions::new(default_server_path()?))?;
//! let id = PluginId::Clap(ClapId::new("com.example.plugin".to_owned()).unwrap());
//! let mut plugin = server
//!     .load("/usr/lib/clap/example.clap", &id, Host::new("my host", "1.0"))
//!     .recv_timeout(limit)?;
//! let ports = plugin.ports().recv_timeout(limit)?;
//! let state = plugin.save().recv_timeout(limit)?;
//! let closed = plugin.close().recv_timeout(limit)?;
//! # let _ = (ports, state, closed);
//! # Ok(())
//! # }
//! ```
//!
//! # Features
//!
//! `ara` (off by default): [ARA](https://github.com/Celemony/ARA_SDK) on the plugins of a server, over `tutti-ara`'s
//! values; it links no format binding. With it on, the section on ARA follows.

#![forbid(unsafe_code)]
#![cfg_attr(feature = "ara", doc = include_str!("ara.md"))]

mod activation;
#[cfg(feature = "ara")]
mod ara;
mod connection;
mod editor;
mod gestures;
mod heard;
mod host;
mod plugin;
mod processor;
mod reply;
mod server;
mod values;
#[doc(hidden)]
pub mod wire;

pub use activation::{Activate, Close, Controller, Deactivate, Deactivated};
#[cfg(feature = "ara")]
pub use ara::{
    AraFactory, Bound, CloseError, Content, ContentEvent, ContentTarget, DocumentController, Edit,
    EditOutcome, EditorRenderer, EditorView, Events, HeadTailTimes, Initialized, Notices,
    PlaybackRenderer,
};
pub use editor::Editor;
pub use host::Host;
pub use plugin::Plugin;
pub use processor::{ProcessError, Processor, PushError, PushErrorKind};
pub use reply::{RecvTimeoutError, Reply, TryRecvError};
pub use server::{Server, ServerOptions, default_server_path};
// The crates whose types the public API has, so an app names them without pinning their revisions itself.
pub use raw_window_handle;
#[cfg(feature = "ara")]
pub use tutti_ara;
pub use tutti_buffers;
pub use tutti_events;
pub use tutti_midi1;
pub use tutti_music;
pub use tutti_param;
pub use tutti_plugin_db;
pub use tutti_plugin_types;
pub use tutti_plugin_types::{
    Activation, Closed, ControllerCounts, EditorSize, Error, ErrorKind, Event, Failed, InstanceId,
    Notice, OutEvent, Output, ParamInfo, Ports, Process, ProcessorCounts, Setup, State,
};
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
