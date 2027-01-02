use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Poll, ready};
use std::thread;

use tutti_plugin_types::{Error, ErrorKind, Host, InstanceId, PluginSource, Ports};

use crate::connection::Connection;
use crate::connection::ServerKiller;
use crate::front::InAppConnector;
use crate::plugin::Identity;
use crate::reply::{another, ready};
use tutti_plugin_types::Exit;

use crate::reports::Reports;
use crate::watchdog::Timeouts;
use crate::{Plugin, Reply};
use tutti_plugin_types::hosting::{self, NoAnswer};
use tutti_plugin_wire::{Answer, Ask};

/// The next instance's number. The client numbers, as two servers would number the same.
static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);

/// A number no other object of a server's that this process names has.
pub(crate) fn next_id() -> InstanceId {
    InstanceId(NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed))
}

/// What runs plugins for your app: a process of its own, or a server on your app's main thread
/// that you [connect](Server::connect) to.
///
/// If a plugin crashes or hangs in a server process, only that server is lost and your app keeps
/// running. One server can run many plugins, but they are lost together. To keep plugins apart,
/// start a server for each.
///
/// A clone of a `Server` is another handle to the same server, and starts no process. Keep one
/// wherever your app loads plugins.
///
/// The server keeps running while you have the `Server` or a clone of it, one of its plugins (a
/// [`Plugin`] or a [`Controller`](crate::Controller)) or a [`Reply`]. When the last
/// of these is dropped, the process is killed, or the connection closed.
///
/// # Examples
///
/// ```no_run
/// use std::time::Duration;
///
/// use tutti_plugin_client::{Server, Timeouts};
/// use tutti_plugin_client::Host;
///
/// # fn example(program: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
/// let timeout = Duration::from_secs(10);
/// let server = Server::spawn(program, Timeouts::new().with_spawn(timeout)).wait()?;
///
/// let host = Host::new("my app", "1.0");
/// let (plugin, reports) = server.load("Synth.clap", &host).wait_timeout(timeout)?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct Server {
    pub(crate) connection: Arc<Connection>,
}

/// A plugin loaded in a server of its own, as [`load`] answers.
#[derive(Debug)]
pub struct Loaded {
    /// The server the plugin is in.
    pub server: Server,
    /// The plugin, not yet activated.
    pub plugin: Plugin,
    /// What the plugin says from now on.
    pub reports: Reports,
    /// The plugin's ports, for a [`Layout`](crate::Layout).
    pub ports: Ports,
}

/// Starts a server, loads one plugin in it and asks for its ports: what
/// [`Server::spawn`], [`Server::load`] and [`Plugin::ports`] do in turn, as one reply.
///
/// `program`, `timeouts` and `source` are those of [`Server::spawn`] and [`Server::load`].
/// Dropping the reply kills the server, and so does a failure.
///
/// # Errors
///
/// Those of the three calls.
///
/// # Examples
///
/// ```no_run
/// use std::time::Duration;
/// use tutti_plugin_client::{Host, Timeouts};
///
/// # fn example(program: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
/// let host = Host::new("my app", "1.0");
/// let loaded = tutti_plugin_client::load(program, "Synth.clap", &host, Timeouts::new())
///     .wait_timeout(Duration::from_secs(60))?;
/// println!("{}: {:?}", loaded.plugin.name(), loaded.ports);
/// # Ok(())
/// # }
/// ```
pub fn load(
    program: impl AsRef<Path>,
    source: impl Into<PluginSource>,
    host: &Host,
    timeouts: Timeouts,
) -> Reply<Loaded> {
    let spawning = Server::spawn(program, timeouts);
    load_once_started(spawning, source.into(), host.clone())
}

/// Connects to the server in your app, loads one plugin there and asks for its ports: [`load`]
/// with a connector in the place of the program, as [`Server::connect`] is to [`Server::spawn`].
///
/// # Errors
///
/// Those of [`Server::connect`], [`Server::load`] and [`Plugin::ports`].
pub fn load_in_app(
    connector: &InAppConnector,
    source: impl Into<PluginSource>,
    host: &Host,
    timeouts: Timeouts,
) -> Reply<Loaded> {
    let connecting = Server::connect(connector, timeouts);
    load_once_started(connecting, source.into(), host.clone())
}

fn load_once_started(starting: Reply<Server>, source: PluginSource, host: Host) -> Reply<Loaded> {
    enum Stage {
        Spawning(Reply<Server>, PluginSource, Host),
        Loading(Server, Reply<(Plugin, Reports)>),
        Asking(Server, Plugin, Reports, Reply<Ports>),
        Done,
    }
    let mut stage = Stage::Spawning(starting, source, host);
    hosting::from_poll(move |cx| {
        loop {
            stage = match std::mem::replace(&mut stage, Stage::Done) {
                Stage::Spawning(mut reply, source, host) => match Pin::new(&mut reply).poll(cx) {
                    Poll::Pending => {
                        stage = Stage::Spawning(reply, source, host);
                        return Poll::Pending;
                    }
                    Poll::Ready(server) => {
                        let server = match server {
                            Ok(server) => server,
                            Err(error) => return Poll::Ready(Err(error)),
                        };
                        let loading = server.load(source, &host);
                        Stage::Loading(server, loading)
                    }
                },
                Stage::Loading(server, mut reply) => match Pin::new(&mut reply).poll(cx) {
                    Poll::Pending => {
                        stage = Stage::Loading(server, reply);
                        return Poll::Pending;
                    }
                    Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                    Poll::Ready(Ok((mut plugin, reports))) => {
                        let ports = plugin.ports();
                        Stage::Asking(server, plugin, reports, ports)
                    }
                },
                Stage::Asking(server, plugin, reports, mut reply) => {
                    match Pin::new(&mut reply).poll(cx) {
                        Poll::Pending => {
                            stage = Stage::Asking(server, plugin, reports, reply);
                            return Poll::Pending;
                        }
                        Poll::Ready(ports) => {
                            return Poll::Ready(ports.map(|ports| Loaded {
                                server,
                                plugin,
                                reports,
                                ports,
                            }));
                        }
                    }
                }
                Stage::Done => return Poll::Ready(Err(NoAnswer::no_answer())),
            };
        }
    })
}

/// What `start` answers, which runs on a thread of its own: making a process can be slow, and no
/// caller waits for it. A connection it makes for a reply that is dropped by then ends there.
fn started_on_own_thread(start: impl FnOnce() -> Reply<Server> + Send + 'static) -> Reply<Server> {
    let (sender, mut starting) = hosting::channel::<Reply<Server>, Error>();
    let thread = thread::Builder::new()
        .name("tp-server-start".to_owned())
        .spawn(move || sender.send(Ok(start())));
    if let Err(error) = thread {
        let error =
            Error::new(ErrorKind::Io, "spawn: no thread to start the server").with_source(error);
        return Reply::ready(Err(error));
    }
    let mut greeting: Option<Reply<Server>> = None;
    hosting::from_poll(move |cx| {
        loop {
            match &mut greeting {
                Some(reply) => return Pin::new(reply).poll(cx),
                None => greeting = Some(ready!(Pin::new(&mut starting).poll(cx))?),
            }
        }
    })
}

/// The [`Server`] of a connection just started, once its first message has come.
fn once_greeted(
    started: Result<(Arc<Connection>, Reply<()>), Error>,
    call: &'static str,
) -> Reply<Server> {
    let (connection, mut greeted) = match started {
        Ok(started) => started,
        Err(error) => return Reply::ready(Err(error)),
    };
    let mut connection = Some(connection);
    hosting::from_poll(move |cx| {
        let answer = ready!(Pin::new(&mut greeted).poll(cx));
        let Some(connection) = connection.take() else {
            return Poll::Ready(Err(NoAnswer::no_answer()));
        };
        Poll::Ready(match answer {
            Ok(()) => Ok(Server { connection }),
            Err(error) if error.kind() == ErrorKind::Gone => Err(connection.start_error(call)),
            Err(error) => Err(error),
        })
    })
}

impl Server {
    /// Starts a server process. The reply has the server once it is ready.
    ///
    /// The process is made on a thread of its own, so this returns at once, however long the
    /// system takes to make it.
    ///
    /// So the process gets the environment and the working directory as they are when it is made,
    /// which may be after this returns: do not change either for one server. A `program` with a
    /// folder in its path is the exception, and is followed from the directory of the call. A bare
    /// name is searched for, with the `PATH` of the moment the process is made.
    ///
    /// `program` is the program to run as the server. With the `tutti-plugin` crate, pass its
    /// `ChildProgram`, which uses your own app. The server is killed past the limits of
    /// `timeouts`, from its start on. It has 30 seconds to be ready, unless `timeouts` says
    /// [otherwise](Timeouts::with_spawn). Dropping the reply kills it, also while it is being
    /// made. On Windows, an app that exits between the making of the process and its entry into
    /// its job leaves it behind, suspended.
    ///
    /// What a plugin prints appears in your app's output.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::NotFound`]: `program` does not exist.
    /// - [`ErrorKind::TimedOut`]: the server was not ready in time. It is killed.
    /// - [`ErrorKind::Incompatible`]: the server was built from another version of this crate.
    /// - [`ErrorKind::Gone`]: the process ended before it was ready, for example because `program`
    ///   is not a server.
    /// - [`ErrorKind::Io`]: the system could not start the process.
    pub fn spawn(program: impl AsRef<Path>, timeouts: Timeouts) -> Reply<Server> {
        let mut program = program.as_ref().to_owned();
        // A path with a folder in it is followed from where the app stands now, not from where it
        // stands when the thread gets to it. A bare name is searched for, as `Command` does.
        if program.is_relative()
            && program.components().count() > 1
            && let Ok(full) = std::path::absolute(&program)
        {
            program = full;
        }
        started_on_own_thread(move || once_greeted(Connection::spawn(&program, timeouts), "spawn"))
    }

    /// Connects to a server that runs on your app's main thread, which `connector` leads to. The
    /// reply has the server once that thread has taken the connection. Use one for each plugin you
    /// want to lose alone. Dropping the reply ends the connection.
    ///
    /// What differs from a server [you spawn](Server::spawn):
    ///
    /// - A limit of `timeouts` counts from when the server takes the call, so time your app keeps
    ///   that thread busy does not count. [`kill`](Server::kill) and a limit end the connection, not a
    ///   process.
    /// - The connection ends at once, waiting for nothing, and its [`Exit`] has no status.
    /// - Dropping the last handle waits for neither the server nor the notify function.
    /// - The server in the app loads Audio Units alone. Their editors go into windows of their own
    ///   ([`Editor::open_window`](crate::Editor#in-its-own-window)) or into views of yours
    ///   ([`Editor::open_in`](crate::Editor#inside-your-view-on-macos)). It has no ARA: the ARA calls
    ///   fail with [`ErrorKind::Unsupported`].
    ///
    /// On that thread, no wait of a [`Reply`] blocks: await it, or look with
    /// [`try_wait`](Reply::try_wait).
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::TimedOut`]: the server took the connection and was not ready in time.
    /// - [`ErrorKind::Gone`]: the server is no longer there.
    /// - [`ErrorKind::Incompatible`]: the server was built from another version of this crate.
    /// - [`ErrorKind::Io`]: the system could not make the channel or a thread.
    /// - What the server refuses a connection with.
    pub fn connect(connector: &InAppConnector, timeouts: Timeouts) -> Reply<Server> {
        once_greeted(Connection::connect(connector, timeouts), "connect")
    }

    /// Loads a plugin in the server.
    ///
    /// `source` is usually the path of a `.clap` or `.vst3` file. Some files hold several plugins:
    /// use [`PluginSource::with_id`] to say which one you want. A plugin found by a scan can be
    /// passed directly. An Audio Unit is loaded by its id alone, such as `au:aufx/dely/appl`.
    ///
    /// The errors are those of `Plugin::load` for a plugin in your own process, their messages too
    /// ending with the file and the id, and
    /// [`ErrorKind::Gone`] if the server has ended.
    ///
    /// A relative path starts from the folder your app was in when it started the server.
    ///
    /// See [`Server`]'s [examples](Server#examples).
    pub fn load(&self, source: impl Into<PluginSource>, host: &Host) -> Reply<(Plugin, Reports)> {
        let source = source.into();
        if let Err(error) = source.format() {
            return ready(Err(error), Arc::clone(&self.connection));
        }
        let instance = next_id();
        let reports = self.connection.add(instance, host.notify());
        let ask = Ask::Load {
            file: source.path().map(|path| path.as_os_str().to_owned()),
            id: source.id().cloned(),
            host_name: host.name().to_owned(),
            host_version: host.version().to_owned(),
        };
        let link = Arc::downgrade(&self.connection);
        self.connection.ask(instance, ask, move |answer| {
            // Every failure of a load that was asked passes here, so here the plugin is named: an
            // error of the hosting itself, as of a hang, has no name yet.
            let loaded = (|| {
                let connection = link
                    .upgrade()
                    .ok_or_else(|| Error::new(ErrorKind::Gone, "load: the server was dropped"))?;
                match answer {
                    Ok(Answer::Loaded {
                        editor,
                        plugin_id,
                        name,
                        vendor,
                        version,
                    }) => {
                        let identity = Arc::new(Identity {
                            source: source.clone().with_id(plugin_id.clone()),
                            plugin_id,
                            name,
                            vendor,
                            version,
                        });
                        let plugin = Plugin::new(connection, instance, identity, editor);
                        Ok((plugin, Reports::new(reports)))
                    }
                    Ok(_) => {
                        connection.remove(instance);
                        Err(another("load"))
                    }
                    Err(error) => {
                        connection.remove(instance);
                        Err(error)
                    }
                }
            })();
            loaded.map_err(|error: Error| error.with_plugin(&source))
        })
    }

    /// Kills the server and everything it started. It does not wait. A
    /// [connection to the server in your app](Server::connect) is ended instead.
    ///
    /// Use it when a plugin hangs, for example in a [menu item](Timeouts#a-plugins-menu-items),
    /// which no limit finds. Every unanswered [`Reply`] then fails with [`ErrorKind::Gone`], and
    /// so does everything new you ask of the server.
    pub fn kill(&self) {
        self.connection.kill();
    }

    /// Returns a [`ServerKiller`], which kills the server from any thread, the audio thread among
    /// them.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(server: &tutti_plugin_client::Server) {
    /// let killer = server.killer();
    /// std::thread::spawn(move || killer.kill());
    /// # }
    /// ```
    #[must_use]
    pub fn killer(&self) -> ServerKiller {
        self.connection.killer()
    }

    /// Returns a reply that is answered when the server ends, by itself or not. Each plugin's
    /// [`Reports`] also says so, as its last report.
    ///
    /// Waiting on it keeps the server running.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(server: &tutti_plugin_client::Server)
    /// # -> Result<(), tutti_plugin_client::Error> {
    /// let exit = server.ended().await?;
    /// println!("ended: {:?}, {:?}", exit.cause(), exit.status());
    /// # Ok(())
    /// # }
    /// ```
    pub fn ended(&self) -> Reply<Exit> {
        self.connection.ended()
    }

    /// Sets how long the server may take before it is killed as hanging. See [`Timeouts`].
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use tutti_plugin_client::Timeouts;
    ///
    /// # fn example(server: &tutti_plugin_client::Server) {
    /// // A plugin that reads from a slow disk in its calls.
    /// server.set_timeouts(Timeouts::new().with_call(Duration::from_secs(60)));
    /// # }
    /// ```
    pub fn set_timeouts(&self, timeouts: Timeouts) {
        self.connection.set_timeouts(timeouts);
    }

    /// Returns how the server process ended, or `None` while it is running, and always for a
    /// [connection to the server in your app](Server::connect), which is no process:
    /// [`ended`](Server::ended) says that it has.
    ///
    /// Use it after an [`ErrorKind::Gone`] to find out whether the server crashed.
    pub fn exit_status(&self) -> Option<ExitStatus> {
        self.connection.exit_status()
    }
}
