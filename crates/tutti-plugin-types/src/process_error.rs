use std::fmt::{self, Write as _};

use crate::{Error, ErrorKind};

/// The bytes of text a [`ProcessError`] carries: its reason, then its cause.
const TEXT: usize = 124;

/// Why a block, a flush or a reset failed.
///
/// It works like an [`Error`], but creating and dropping it does not allocate, so it is safe on the
/// audio thread. For that, the message and its cause are cut to 124 bytes together. With `?` it
/// turns into an [`Error`], which does allocate.
///
/// When a block fails, fill your outputs with silence.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{Error, ErrorKind, ProcessError};
///
/// let error = ProcessError::new(ErrorKind::Refused, "process: the plugin reported a failure")
///     .with_source("status 3");
/// assert_eq!(error.kind(), ErrorKind::Refused);
/// assert_eq!(error.source_text(), Some("status 3"));
///
/// // Keeps the kind, the message and the cause, but allocates: not for the audio thread.
/// let error = Error::from(error);
/// assert_eq!(error.to_string(), "process: the plugin reported a failure");
/// ```
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ProcessError {
    kind: ErrorKind,
    text: Text,
}

// Small enough to return in a `Result`: `clippy::result_large_err` refuses 128 bytes and more.
const _: () = assert!(size_of::<ProcessError>() < 128);

impl ProcessError {
    /// Creates an error with a message.
    ///
    /// See [`ProcessError`] for an example.
    pub fn new(kind: ErrorKind, reason: impl fmt::Display) -> ProcessError {
        let mut text = Text {
            bytes: [0; TEXT],
            len: 0,
            source_at: 0,
        };
        // A write that fails is one that was cut.
        let _ = write!(text, "{reason}");
        text.source_at = text.len;
        ProcessError { kind, text }
    }

    /// Adds the text of what caused this error, as far as it fits.
    ///
    /// See [`ProcessError`] for an example.
    #[must_use]
    pub fn with_source(mut self, source: impl fmt::Display) -> ProcessError {
        self.text.len = self.text.source_at;
        let _ = write!(self.text, "{source}");
        self
    }

    /// Returns the kind of the error.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Returns the message, the same text that printing the error gives. It starts with `process:`,
    /// `flush:` or `reset:`, or `send:` or `recv:` for a plugin in a server, or `push:` for one
    /// made from a [`PushError`](crate::PushError).
    pub fn reason(&self) -> &str {
        self.text.reason()
    }

    /// Returns the text of what caused this error, without allocating.
    pub fn source_text(&self) -> Option<&str> {
        self.text.source_text()
    }
}

impl fmt::Display for ProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason())
    }
}

impl fmt::Debug for ProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProcessError")
            .field("kind", &self.kind)
            .field("reason", &self.reason())
            .field("source", &self.text.source_text())
            .finish()
    }
}

impl std::error::Error for ProcessError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.text
            .source_text()
            .map(|_| &self.text as &(dyn std::error::Error + 'static))
    }
}

impl From<ProcessError> for Error {
    fn from(failed: ProcessError) -> Error {
        let error = Error::new(failed.kind, failed.reason().to_owned());
        match failed.text.source_text() {
            None => error,
            Some(_) => error.with_source(failed.text),
        }
    }
}

/// A reason and then its cause. As an error it is the cause.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Text {
    bytes: [u8; TEXT],
    len: u8,
    /// Where the cause starts; `len` when there is none.
    source_at: u8,
}

impl Text {
    fn all(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or_default()
    }

    fn reason(&self) -> &str {
        self.all()
            .get(..usize::from(self.source_at))
            .unwrap_or_default()
    }

    fn source_text(&self) -> Option<&str> {
        self.all()
            .get(usize::from(self.source_at)..)
            .filter(|source| !source.is_empty())
    }
}

impl fmt::Write for Text {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let at = usize::from(self.len);
        let mut end = text.len().min(TEXT - at);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.bytes[at..at + end].copy_from_slice(&text.as_bytes()[..end]);
        // No longer than `TEXT`, which a byte holds.
        self.len = u8::try_from(at + end).unwrap_or(0);
        // An error stops what is being formatted, so nothing is written after a cut.
        if end == text.len() {
            Ok(())
        } else {
            Err(fmt::Error)
        }
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.source_text().unwrap_or_default())
    }
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.source_text().unwrap_or_default(), f)
    }
}

impl std::error::Error for Text {}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use super::*;

    #[test]
    fn a_reason_has_the_room_before_its_cause() {
        let long = "é".repeat(TEXT);
        let error = ProcessError::new(ErrorKind::Refused, "process: it failed").with_source(&long);
        assert_eq!(error.reason(), "process: it failed");
        let cause = error.source().unwrap().to_string();
        assert_eq!(cause, long[..(TEXT - error.reason().len()) / 2 * 2]);
        let full =
            ProcessError::new(ErrorKind::Refused, "r".repeat(TEXT + 1)).with_source("a cause");
        assert_eq!(full.reason(), "r".repeat(TEXT));
        assert!(full.source().is_none());
    }

    #[test]
    fn a_process_error_becomes_an_error_with_its_cause() {
        let failed = ProcessError::new(ErrorKind::Gone, "process: gone");
        let error = Error::from(failed);
        assert_eq!(error.kind(), ErrorKind::Gone);
        assert_eq!(error.reason(), "process: gone");
        assert!(error.source().is_none());
        let error = Error::from(failed.with_source("it crashed"));
        assert_eq!(error.source().unwrap().to_string(), "it crashed");
    }
}
