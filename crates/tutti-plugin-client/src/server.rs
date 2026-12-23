use std::io;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tutti_plugin_child::executable_beside;
use tutti_plugin_db::PluginId;
use tutti_plugin_types::{Error, ErrorKind, InstanceId};

use crate::connection::Connection;
use crate::wire::{Answer, Ask};
use crate::{Host, Plugin, Reply};

/// How a server is started: the executable and how long it may take to say what it speaks.
#[derive(Clone, Debug)]
pub struct ServerOptions {
    /// The server executable: [`default_server_path`], or any path.
    pub path: PathBuf,
    /// How long [`Server::spawn`] waits for the server's first message.
    pub spawn_limit: Duration,
}

impl ServerOptions {
    /// The executable at `path`, with 10 seconds to start.
    pub fn new(path: impl Into<PathBuf>) -> ServerOptions {
        ServerOptions {
            path: path.into(),
            spawn_limit: Duration::from_secs(10),
        }
    }
}

/// The server executable next to the running executable: `tutti-plugin-server`, with the OS's executable suffix.
///
/// It looks nowhere else, never on `PATH` and never in an environment variable. [`ServerOptions::new`] takes any path.
///
/// # Errors
///
/// The running executable's path is unknown, or there is no file by that name beside it
/// ([`io::ErrorKind::NotFound`]).
pub fn default_server_path() -> io::Result<PathBuf> {
    executable_beside(&std::env::current_exe()?, "tutti-plugin-server")
}

/// The next instance's number. The client numbers, as two servers would number the same.
static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);

/// A number no other object of a server's that this process names has.
pub(crate) fn next_id() -> InstanceId {
    InstanceId(NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed))
}

/// One server process. See the [crate's documentation](crate) for its threads and what keeps it running.
#[derive(Debug)]
pub struct Server {
    connection: Arc<Connection>,
}

impl Server {
    /// Starts a server process and waits for its first message, which says what it speaks.
    ///
    /// The server's standard output and error are the app's, so a plugin that prints is seen; its standard input ends
    /// at once.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::NotFound`]: there is no executable at the path.
    /// - [`ErrorKind::TimedOut`]: no first message within [`ServerOptions::spawn_limit`]. The process is killed.
    /// - [`ErrorKind::Incompatible`]: the server speaks another protocol or is of another version, or what it sent is
    ///   no first message.
    /// - [`ErrorKind::Gone`]: the process ended first.
    /// - [`ErrorKind::Io`]: the OS refused the process, the channel or a thread.
    pub fn spawn(options: ServerOptions) -> Result<Server, Error> {
        Ok(Server {
            connection: Connection::spawn(&options)?,
        })
    }

    /// Loads the plugin `id` names from the file at `file` into the server, inactive: the server runs
    /// `tutti_plugin_host::Load` on its main thread, with its rules and errors. A relative path is read from the
    /// working directory the server was started in.
    ///
    /// The id of the [`Plugin`] is this process's: no two plugins it loads share one, in one server or in two.
    pub fn load(&self, file: impl Into<PathBuf>, id: &PluginId, host: Host) -> Reply<Plugin> {
        let instance = next_id();
        let format = id.format();
        self.connection.add(instance, host.wake());
        let ask = Ask::Load {
            file: file.into().into_os_string(),
            id: id.clone(),
            host_name: host.name().to_owned(),
            host_version: host.version().to_owned(),
        };
        let link = Arc::downgrade(&self.connection);
        self.connection.ask(instance, ask, move |answer| {
            let connection = link
                .upgrade()
                .ok_or_else(|| Error::new(ErrorKind::Gone, "load: the server was dropped"))?;
            match answer {
                Ok(Answer::Loaded) => Ok(Plugin::new(connection, instance, format)),
                Ok(_) => {
                    connection.remove(instance);
                    Err(Error::new(
                        ErrorKind::Malformed,
                        "load: another call's answer",
                    ))
                }
                Err(error) => {
                    connection.remove(instance);
                    Err(error)
                }
            }
        })
    }

    /// Kills the server process and what it started, without waiting. Every open [`Reply`] then answers
    /// [`ErrorKind::Gone`], and so does everything asked of the server or its plugins afterwards.
    pub fn kill(&self) {
        self.connection.kill();
    }

    /// How the server process ended (its status, or on unix the signal that ended it); `None` while it runs. A
    /// [`Reply`] that answered [`ErrorKind::Gone`] because the server ended did so after this became `Some`.
    pub fn exit(&self) -> Option<ExitStatus> {
        self.connection.exit()
    }
}
