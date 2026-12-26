use std::error;
use std::fmt;

use crate::Error;

/// Why a reply gave no value: the error of `Reply::try_recv` for a plugin in your process and for
/// one in a server.
#[derive(Debug)]
pub enum TryRecvError<E = Error> {
    /// No answer yet.
    Empty,
    /// The call failed.
    Failed(E),
}

impl<E: fmt::Display> fmt::Display for TryRecvError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TryRecvError::Empty => f.write_str("reply: no answer yet"),
            TryRecvError::Failed(error) => error.fmt(f),
        }
    }
}

impl<E: error::Error> error::Error for TryRecvError<E> {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            TryRecvError::Empty => None,
            TryRecvError::Failed(error) => error.source(),
        }
    }
}
