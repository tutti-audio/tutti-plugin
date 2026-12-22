use std::fmt;

/// What a caller acts on when a plugin call fails.
///
/// The set grows: match it with a wildcard arm.
///
/// ```
/// use tutti_plugin_types::ErrorKind;
/// fn retry(kind: ErrorKind) -> bool {
///     match kind {
///         ErrorKind::Busy => true,
///         _ => false,
///     }
/// }
/// assert!(retry(ErrorKind::Busy));
/// assert!(!retry(ErrorKind::Gone));
/// ```
///
/// A `match` that names every variant and has no wildcard arm does not compile outside this crate:
///
/// ```compile_fail
/// use tutti_plugin_types::ErrorKind;
/// fn retry(kind: ErrorKind) -> bool {
///     match kind {
///         ErrorKind::Refused | ErrorKind::Malformed | ErrorKind::Incompatible | ErrorKind::NotFound
///         | ErrorKind::Unsupported | ErrorKind::InvalidInput | ErrorKind::Busy | ErrorKind::Gone
///         | ErrorKind::MainThread | ErrorKind::Panicked | ErrorKind::Io | ErrorKind::OutOfMemory
///         | ErrorKind::TimedOut => true,
///     }
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum ErrorKind {
    /// The plugin refused the call.
    Refused,
    /// Bytes or a structure the plugin or the caller handed over are not what their format says.
    Malformed,
    /// The plugin cannot take what the caller asked for (a sample width, a layout).
    Incompatible,
    /// A named file, class, parameter or port does not exist.
    NotFound,
    /// The plugin does not offer the feature, or this build does not carry the format.
    Unsupported,
    /// An argument the call checks is out of range or otherwise invalid.
    InvalidInput,
    /// The call was refused because another call holds what it needs; it is not queued.
    Busy,
    /// The instance or what it names is gone.
    Gone,
    /// The call is for the main thread and was made elsewhere.
    MainThread,
    /// The plugin panicked or crashed inside the call.
    Panicked,
    /// The operating system failed.
    Io,
    /// An allocation failed.
    OutOfMemory,
    /// The call did not answer in time. It may still run and answer later.
    TimedOut,
}

/// A plugin call's failure: its [`ErrorKind`], a reason, and the cause when there is one.
///
/// `Display` is the reason (`"<call>: <what>"`) and [`source`](std::error::Error::source) is the cause.
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    reason: String,
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl Error {
    /// An error of `kind`, saying `reason`, with no cause.
    pub fn new(kind: ErrorKind, reason: impl Into<String>) -> Self {
        Self {
            kind,
            reason: reason.into(),
            source: None,
        }
    }

    /// This error with `source` as its cause, replacing any earlier one.
    #[must_use]
    pub fn with_source(
        mut self,
        source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        self.source = Some(source.into());
        self
    }

    /// What a caller acts on.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The reason, as `Display` prints it.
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

/// The wire form is the kind, the reason and the cause chain flattened to text; a received cause is a text error.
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
