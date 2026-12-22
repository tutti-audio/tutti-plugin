//! Why a block did not run, and the bounds of the block itself. Nothing here allocates.

use std::fmt;

use tutti_plugin_types::{Error, ErrorKind};

use crate::format::each_format;

/// The most audio ports a plugin declares in one direction for the layer to activate it: the list of buffers one block
/// is handed to the binding in lives on the stack, at this capacity.
pub(crate) const MAX_AUDIO_PORTS: usize = 128;

/// Why a block did not run, a flush failed or a reset did nothing. It is what
/// [`Processor::process`](crate::Processor::process), [`Processor::flush`](crate::Processor::flush) and
/// [`Processor::reset`](crate::Processor::reset) return, and unlike
/// [`Error`] it is built without allocating: the reason is fixed text and the binding's own error, the
/// [`source`](std::error::Error::source), is held by value. Off the audio thread, `?` turns it into an [`Error`]
/// (which allocates).
///
/// The caller writes silence to the outputs of a block that returned one.
#[derive(Debug)]
pub struct ProcessError {
    kind: ErrorKind,
    reason: &'static str,
    cause: Option<Cause>,
}

#[derive(Debug)]
pub(crate) enum Cause {
    #[cfg(feature = "clap")]
    Clap(tutti_clap::Error),
    #[cfg(feature = "vst3")]
    Vst3(tutti_vst3::Error),
}

impl ProcessError {
    pub(crate) fn new(kind: ErrorKind, reason: &'static str) -> ProcessError {
        ProcessError {
            kind,
            reason,
            cause: None,
        }
    }

    pub(crate) fn caused(kind: ErrorKind, reason: &'static str, cause: Cause) -> ProcessError {
        ProcessError {
            kind,
            reason,
            cause: Some(cause),
        }
    }

    /// What the caller acts on.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The reason, as `Display` prints it: `"process: <what>"`, `"flush: <what>"` or `"reset: <what>"`.
    pub fn reason(&self) -> &'static str {
        self.reason
    }
}

impl fmt::Display for ProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason)
    }
}

impl std::error::Error for ProcessError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause.as_ref().map(|cause| {
            each_format!(cause, Cause(error) => error as &(dyn std::error::Error + 'static))
        })
    }
}

impl From<ProcessError> for Error {
    fn from(failed: ProcessError) -> Error {
        let error = Error::new(failed.kind, failed.reason);
        match failed.cause {
            None => error,
            Some(cause) => each_format!(cause, Cause(cause) => error.with_source(cause)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_error_converts_to_an_error() {
        let error = Error::from(ProcessError::new(ErrorKind::Gone, "process: gone"));
        assert_eq!(error.kind(), ErrorKind::Gone);
        assert_eq!(error.reason(), "process: gone");
    }
}
