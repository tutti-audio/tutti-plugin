use std::fmt;
use std::sync::Arc;

/// The wake: called from any thread, never blocks the caller.
pub(crate) type Wake = Arc<dyn Fn() + Send + Sync>;

/// Who is hosting: the name and version a plugin is told, and the wake it may raise.
///
/// A host is built once and handed to each [`Load`](crate::Load); it is cheap to clone.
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

    /// Sets the wake a plugin raises when it has something for the main thread: `wake` runs after the plugin raises a
    /// notice, at most once between two takes
    /// ([`Controller::take_notices`](crate::Controller::take_notices)). A CLAP plugin's notice raised on the thread
    /// that loaded it runs no wake, so the app also takes after its own calls. The exception is a main-thread call it asks
    /// for from inside one, for which the wake runs in the take that made the first.
    ///
    /// An edit a CLAP plugin's user makes arrives in a block's output and runs no wake, so the app also takes after
    /// blocks.
    ///
    /// It may run on the audio thread, so it must not allocate, lock or wait: unpark a thread, write an eventfd. A
    /// panic in it is caught by the binding.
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
