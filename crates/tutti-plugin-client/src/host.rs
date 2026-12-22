use std::fmt;
use std::sync::Arc;

/// The wake: runs on the server's reader thread.
pub(crate) type Wake = Arc<dyn Fn() + Send + Sync>;

/// Who is hosting: the name and version a plugin is told, and the wake.
///
/// A host is built once and handed to each [`Server::load`](crate::Server::load); it is cheap to clone.
#[derive(Clone)]
pub struct Host {
    name: String,
    version: String,
    wake: Option<Wake>,
}

impl Host {
    /// A host called `name` at `version`, with no wake.
    ///
    /// A CLAP plugin is told both as C strings, so a name or version that holds a NUL byte is refused when a CLAP
    /// plugin is loaded ([`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput)).
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Host {
        Host {
            name: name.into(),
            version: version.into(),
            wake: None,
        }
    }

    /// Sets the wake of the plugins loaded for this host: `wake` runs after an answer of one of their
    /// [`Reply`](crate::Reply)s or a notice of one of them has arrived, and once for each of them when the server ends.
    ///
    /// It runs on the server's reader thread, with nothing locked, and may call into this crate, also drop what it
    /// likes. It must not block and above all not wait for a `Reply`: that thread is the one that completes them, and a
    /// drop of the server's last handle on another thread waits for it. Unpark a thread, set a flag, send on a channel.
    /// A panic in it is caught.
    #[must_use]
    pub fn with_wake(mut self, wake: impl Fn() + Send + Sync + 'static) -> Host {
        self.wake = Some(Arc::new(wake));
        self
    }

    /// The name the plugins are told.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The version the plugins are told. VST 3 has no host version to tell, so only CLAP plugins are told it.
    pub fn version(&self) -> &str {
        &self.version
    }

    pub(crate) fn wake(&self) -> Option<Wake> {
        self.wake.clone()
    }
}

impl fmt::Debug for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Host")
            .field("name", &self.name)
            .field("version", &self.version)
            .field("wake", &self.wake.is_some())
            .finish()
    }
}
