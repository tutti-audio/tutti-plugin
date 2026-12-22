//! Using plugins that run in a server process, so that a crash or a hang in a plugin ends that process and not the app.
//!
//! It is not a security sandbox: the server has the user's rights. The server is `tutti-plugin-server`, built from the
//! same revision as this crate; it runs `tutti-plugin-host`, and this crate offers the host's calls over a channel to
//! it. No format binding is linked here, so the app's process never loads plugin code.
//!
//! - [`Server`]: one server process. [`Server::spawn`] starts it, [`Server::load`] loads a plugin in it, as often as
//!   the app likes: the plugins of one server end together. [`Server::kill`] and [`Server::exit`].
//! - [`Plugin`]: a loaded, inactive plugin. So far a plugin cannot be activated.
//! - [`Reply`]: what asks the server returns one at once, the receiving end of one answer.
//! - [`Host`]: who is hosting, and the wake that runs when an answer or a notice has arrived.
//!
//! Every error is an [`Error`]. A server that has ended answers [`ErrorKind::Gone`] to everything, the [`Reply`]s that
//! were open at once. Nothing restarts by itself: the app spawns a server, loads, and restores the last [`State`] it
//! saved.
//!
//! # What blocks
//!
//! [`Server::spawn`] and the waits of a [`Reply`], each up to a limit the caller gives ([`Reply::recv`] has none). No
//! other call waits for the server, and no drop waits for a hung one.
//!
//! # Threads
//!
//! Each [`Server`] has three threads of its own: `tp-server-read` completes replies, stores notices and runs the wake,
//! `tp-server-write` does the writes that can block, and `tp-server-wait` waits for the process to exit.
//!
//! # Handles
//!
//! A [`Server`], its [`Plugin`]s and their [`Reply`]s each keep the server running. When the last of them is dropped
//! the server process is killed, with what it started.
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

#![forbid(unsafe_code)]

mod connection;
mod host;
mod plugin;
mod reply;
mod server;
#[doc(hidden)]
pub mod wire;

pub use host::Host;
pub use plugin::Plugin;
pub use reply::{RecvTimeoutError, Reply, TryRecvError};
pub use server::{Server, ServerOptions, default_server_path};
// The crates whose types the public API has, so an app names them without pinning their revisions itself.
pub use tutti_buffers;
pub use tutti_param;
pub use tutti_plugin_db;
pub use tutti_plugin_types;
pub use tutti_plugin_types::{
    Closed, Error, ErrorKind, InstanceId, Notice, ParamInfo, Ports, State,
};
pub use tutti_units;

// The handles go where the app's threads do.
const _: () = {
    const fn send<T: Send>() {}
    send::<Server>();
    send::<Plugin>();
    send::<Reply<Plugin>>();
};
