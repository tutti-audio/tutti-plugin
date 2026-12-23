use std::path::Path;
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tutti_plugin_types::{Error, ErrorKind, Host, InstanceId, PluginSource};

use crate::connection::Connection;
use crate::reply;
use crate::{Plugin, Reply};
use tutti_plugin_wire::{Answer, Ask};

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
    /// Starts `program` as a server and waits, for `timeout` at most, for its first message, which says what it speaks.
    ///
    /// The server's standard output and error are the app's, so a plugin that prints is seen; its standard input ends
    /// at once.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::NotFound`]: there is no executable at the path.
    /// - [`ErrorKind::TimedOut`]: no first message within `timeout`. The process is killed.
    /// - [`ErrorKind::Incompatible`]: the server speaks another protocol or is of another version, or what it sent is
    ///   no first message.
    /// - [`ErrorKind::Gone`]: the process ended first.
    /// - [`ErrorKind::Io`]: the OS refused the process, the channel or a thread.
    pub fn spawn(program: impl AsRef<Path>, timeout: Duration) -> Result<Server, Error> {
        Ok(Server {
            connection: Connection::spawn(program.as_ref(), timeout)?,
        })
    }

    /// Loads a plugin for `host` into the server, inactive, as `tutti_plugin_host::Plugin::load` does in process and
    /// with its rules and errors. A relative path is read from the working directory the server was started in.
    ///
    /// The id of the [`Plugin`] is this process's: no two plugins it loads share one, in one server or in two.
    pub fn load(&self, source: impl Into<PluginSource>, host: &Host) -> Reply<Plugin> {
        let source = source.into();
        let format = match source.format() {
            Ok(format) => format,
            Err(error) => {
                return Reply::failed(error, Arc::clone(&self.connection), reply::taken);
            }
        };
        let instance = next_id();
        self.connection.add(instance, host.wake());
        let ask = Ask::Load {
            file: source.path().as_os_str().to_owned(),
            id: source.id().cloned(),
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
