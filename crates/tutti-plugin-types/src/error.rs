use std::fmt;
use std::sync::Arc;

use crate::PluginSource;

/// The kind of an [`Error`], to decide what to do about it.
///
/// More kinds may be added, so a `match` needs a `_` arm.
///
/// Printing a kind gives a few words for people, such as `not found`.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::ErrorKind;
///
/// /// Whether it makes sense to try the same call again.
/// fn should_retry(kind: ErrorKind) -> bool {
///     match kind {
///         ErrorKind::Busy => true,
///         _ => false,
///     }
/// }
/// assert!(should_retry(ErrorKind::Busy));
/// assert_eq!(ErrorKind::NotFound.to_string(), "not found");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum ErrorKind {
    /// The plugin said no.
    Refused,
    /// Data from the plugin or from your app is not valid in the plugin's format.
    Malformed,
    /// The plugin or the other process cannot work with what it was given.
    Incompatible,
    /// There is no such file, plugin, parameter or port, or the menu an action is from has gone.
    NotFound,
    /// The plugin does not have the feature, or your build does not include the plugin's format.
    Unsupported,
    /// An argument is not valid.
    InvalidInput,
    /// Something else is using the plugin right now. You can try again.
    Busy,
    /// The plugin or its process no longer exists.
    Gone,
    /// The call was made on the wrong thread.
    WrongThread,
    /// The plugin panicked or crashed during the call.
    Panicked,
    /// The operating system reported an error.
    Io,
    /// There was not enough memory.
    OutOfMemory,
    /// There was no answer in time. The work may still be going on.
    TimedOut,
    /// The system loaded the plugin in your process, though you asked for another one. The
    /// plugin is not kept.
    LoadedInProcess,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ErrorKind::Refused => "refused",
            ErrorKind::Malformed => "malformed data",
            ErrorKind::Incompatible => "incompatible",
            ErrorKind::NotFound => "not found",
            ErrorKind::Unsupported => "unsupported",
            ErrorKind::InvalidInput => "invalid input",
            ErrorKind::Busy => "busy",
            ErrorKind::Gone => "gone",
            ErrorKind::WrongThread => "wrong thread",
            ErrorKind::Panicked => "panicked",
            ErrorKind::Io => "operating system error",
            ErrorKind::OutOfMemory => "out of memory",
            ErrorKind::TimedOut => "timed out",
            ErrorKind::LoadedInProcess => "loaded in this process",
        })
    }
}

/// Why a call to a plugin failed.
///
/// [`kind`](Self::kind) tells your code what to do. Printing the error gives a message for people,
/// such as `close: the processor belongs to another plugin`. If another error caused this one, it
/// is the [`source`](std::error::Error::source). A clone shares that cause.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{Error, ErrorKind};
///
/// let error = Error::new(ErrorKind::Refused, "restore: the plugin refused the state");
/// assert_eq!(error.kind(), ErrorKind::Refused);
/// assert_eq!(error.to_string(), "restore: the plugin refused the state");
/// ```
#[derive(Debug, Clone)]
pub struct Error {
    kind: ErrorKind,
    reason: String,
    source: Option<Arc<dyn std::error::Error + Send + Sync>>,
}

impl Error {
    /// Creates an error with a message.
    ///
    /// See [`Error`] for an example.
    pub fn new(kind: ErrorKind, reason: impl Into<String>) -> Self {
        Self {
            kind,
            reason: reason.into(),
            source: None,
        }
    }

    /// Sets the error that caused this one.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::error::Error as _;
    /// use tutti_plugin_types::{Error, ErrorKind};
    ///
    /// let cause = std::io::Error::other("the disk is full");
    /// let error = Error::new(ErrorKind::Io, "save: the state was not written").with_source(cause);
    /// assert_eq!(error.source().unwrap().to_string(), "the disk is full");
    /// ```
    #[must_use]
    pub fn with_source(
        mut self,
        source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        self.source = Some(Arc::from(source.into()));
        self
    }

    /// Ends the message with the plugin that a call was about: the file of `source`, its id, or
    /// both.
    ///
    /// The errors of a load have it already, in both hostings. An error that ends with the same
    /// plugin is not changed, so one that crossed from a server is not named twice. Neither is one
    /// that ends with a plugin of the file, if `source` is that file alone.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_types::{Error, ErrorKind, PluginSource};
    ///
    /// let source = PluginSource::new("Synths.clap").with_id("clap:com.example.bass".parse()?);
    /// let error = Error::new(ErrorKind::Refused, "load: the plugin refused").with_plugin(&source);
    /// assert_eq!(
    ///     error.to_string(),
    ///     "load: the plugin refused (plugin clap:com.example.bass in Synths.clap)"
    /// );
    /// assert_eq!(error.with_plugin(&source).reason().matches("Synths").count(), 1);
    /// # Ok::<(), tutti_plugin_types::tutti_plugin_db::ParseIdError>(())
    /// ```
    #[must_use]
    pub fn with_plugin(mut self, source: &PluginSource) -> Self {
        if let (Some(path), None) = (source.path(), source.id())
            && self.reason.contains(" (plugin ")
            && self.reason.ends_with(&format!(" in {})", path.display()))
        {
            return self;
        }
        let plugin = match (source.path(), source.id()) {
            (Some(path), Some(id)) => format!(" (plugin {id} in {})", path.display()),
            (Some(path), None) => format!(" (file {})", path.display()),
            (None, Some(id)) => format!(" (plugin {id})"),
            (None, None) => return self,
        };
        if !self.reason.ends_with(&plugin) {
            self.reason.push_str(&plugin);
        }
        self
    }

    /// Returns the kind of the error.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Returns the message, the same text that printing the error gives.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|e| e as &(dyn std::error::Error + 'static))
    }
}

/// The wire form is the kind, the reason and the cause chain flattened to text; a received cause is
/// a text error.
#[cfg(feature = "serde")]
mod wire {
    use super::{Error, ErrorKind};
    use serde::{Deserialize, Serialize};
    use std::fmt;

    #[derive(Serialize, Deserialize)]
    #[serde(rename = "Error")]
    struct Wire {
        kind: ErrorKind,
        reason: String,
        source: Option<String>,
    }

    /// A cause that crossed the wire: only its text is left.
    #[derive(Debug)]
    struct Text(String);

    impl fmt::Display for Text {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.0)
        }
    }

    impl std::error::Error for Text {}

    impl Serialize for Error {
        fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            let mut chain: Vec<String> = Vec::new();
            let mut cause = std::error::Error::source(self);
            while let Some(e) = cause {
                chain.push(e.to_string());
                cause = e.source();
            }
            let source = (!chain.is_empty()).then(|| chain.join(": "));
            Wire {
                kind: self.kind,
                reason: self.reason.clone(),
                source,
            }
            .serialize(s)
        }
    }

    impl<'de> Deserialize<'de> for Error {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            let Wire {
                kind,
                reason,
                source,
            } = Wire::deserialize(d)?;
            let e = Error::new(kind, reason);
            Ok(match source {
                Some(text) => e.with_source(Text(text)),
                None => e,
            })
        }
    }
}
