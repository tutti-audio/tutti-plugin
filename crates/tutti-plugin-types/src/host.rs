use std::fmt;
use std::sync::Arc;

/// A function that tells your app that a plugin has something for it. It can be called from any
/// thread.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// Your app, as plugins see it: its name and version.
///
/// Create it once and use it for every plugin you load.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::Host;
///
/// let host = Host::new("my app", "1.0");
/// assert_eq!(host.name(), "my app");
/// ```
///
/// Wake your main loop when a plugin has something to say. Here the loop listens on a channel:
///
/// ```
/// use std::sync::mpsc;
/// use tutti_plugin_types::Host;
///
/// let (wake, woken) = mpsc::sync_channel(1);
/// let host = Host::new("my app", "1.0").with_notify(move || {
///     // A full channel means the loop is about to wake anyway.
///     let _ = wake.try_send(());
/// });
///
/// // A plugin runs it, here by hand.
/// host.notify().unwrap()();
/// assert_eq!(woken.try_recv(), Ok(()));
/// ```
#[derive(Clone)]
pub struct Host {
    name: String,
    version: String,
    notify: Option<Notify>,
}

impl Host {
    /// Creates a host with the name and version of your app.
    ///
    /// Neither may contain a NUL byte. If one does, loading a CLAP plugin fails with
    /// [`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput).
    ///
    /// See [`Host`] for an example.
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Host {
        Host {
            name: name.into(),
            version: version.into(),
            notify: None,
        }
    }

    /// Sets a function that runs when a plugin has something for your app, so that you know when to
    /// read its notices.
    ///
    /// It can be called on any thread, even the audio thread. It must return at once and must not
    /// allocate, lock or wait: wake up your main thread and do the work there.
    ///
    /// For a plugin in your own process, it runs once until you take the notices, however many
    /// there are. It also runs when the plugin has what a `set_all` gave it, from the block or
    /// flush that took the last of it, and after a `read_values`. For a plugin in a server, it can
    /// run more often, and also when a reply arrives.
    ///
    /// # When it does not run
    ///
    /// Also take the notices after each call into a CLAP plugin and after blocks, because these do
    /// not run it:
    ///
    /// - What a CLAP plugin reports on the thread that loaded it. The exception is a callback on
    ///   the main thread that it asks for during another such callback.
    /// - Knobs your user moves in a CLAP plugin's window. They arrive with the audio.
    ///
    /// A panic in the function is caught.
    ///
    /// # After a plugin ends
    ///
    /// A plugin has ended when its `close` answers `Ok`, or when you have dropped all you held of
    /// it; the plugins of a server that ended say [`Report::Ended`](crate::Report::Ended). Take
    /// those as the sign. **Do not wait for the function, or what it captured, to be dropped**: a
    /// plugin in your own process that keeps one of the host's objects keeps the function too, for
    /// as long as the process runs, so a captured channel sender never disconnects and a captured
    /// [`Arc`] keeps its count. The function can also run as a plugin ends and just after, so a run
    /// does not mean that the plugin is still there.
    ///
    /// See [`Host`] for an example.
    #[must_use]
    pub fn with_notify(mut self, notify: impl Fn() + Send + Sync + 'static) -> Host {
        self.notify = Some(Arc::new(notify));
        self
    }

    /// Returns the name of your app.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the version of your app. Only CLAP plugins are told it.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Returns the function set with [`with_notify`](Self::with_notify).
    pub fn notify(&self) -> Option<Notify> {
        self.notify.clone()
    }
}

impl fmt::Debug for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Host")
            .field("name", &self.name)
            .field("version", &self.version)
            .field("notify", &self.notify.is_some())
            .finish()
    }
}
