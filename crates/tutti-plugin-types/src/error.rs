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
///         | ErrorKind::MainThread | ErrorKind::NotProcessing | ErrorKind::AlreadyProcessing
///         | ErrorKind::Panicked | ErrorKind::Io | ErrorKind::WrongState | ErrorKind::OutOfMemory => true,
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
    /// The call needs the plugin to be processing and it is not.
    NotProcessing,
    /// The call needs the plugin not to be processing and it is.
    AlreadyProcessing,
    /// The plugin panicked or crashed inside the call.
    Panicked,
    /// The operating system failed.
    Io,
    /// The instance is in a state the call is not valid in.
    WrongState,
    /// An allocation failed.
    OutOfMemory,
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

/// The wire form is the kind and the reason; the cause does not cross, so a received error has none.
#[cfg(feature = "serde")]
mod wire {
    use super::{Error, ErrorKind};
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize)]
    #[serde(rename = "Error")]
    struct Wire {
        kind: ErrorKind,
        reason: String,
    }

    impl Serialize for Error {
        fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            Wire {
                kind: self.kind,
                reason: self.reason.clone(),
            }
            .serialize(s)
        }
    }

    impl<'de> Deserialize<'de> for Error {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            let Wire { kind, reason } = Wire::deserialize(d)?;
            Ok(Error::new(kind, reason))
        }
    }
}
