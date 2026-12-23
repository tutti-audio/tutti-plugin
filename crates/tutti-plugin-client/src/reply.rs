use std::error;
use std::fmt;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use tutti_plugin_types::{Error, ErrorKind, Failed};

use crate::connection::Connection;

/// The receiving end of one answer of the server's.
///
/// Requests are answered in the order they were made, but for [`Controller::deactivate`](crate::Controller::deactivate)
/// and [`Controller::close`](crate::Controller::close), which are answered when the plugin's audio thread has stopped.
/// A wait that times out leaves the reply as it was, to be waited
/// on again. A reply that is dropped, or an answer that comes after that, drops the value as any value drops: a
/// [`Plugin`](crate::Plugin) nobody takes is closed in the server.
///
/// A call that could not be sent, or that failed before it was, has its answer when it returns, and no wake runs for it:
/// look at a reply once before waiting for the wake.
///
/// A reply keeps its server running.
///
/// `E` is the error of the call: [`Error`], or `tutti_ara::Error` for a call of ARA's (the `ara` feature).
#[must_use = "what the server answers is only seen through the reply"]
pub struct Reply<T, E = Error> {
    answer: Receiver<Result<T, E>>,
    /// The error of an answer that was taken already.
    taken: fn() -> E,
    _connection: Arc<Connection>,
}

impl<T, E> Reply<T, E> {
    pub(crate) fn new(
        answer: Receiver<Result<T, E>>,
        connection: Arc<Connection>,
        taken: fn() -> E,
    ) -> Reply<T, E> {
        Reply {
            answer,
            taken,
            _connection: connection,
        }
    }

    /// A call that failed before the server was asked.
    pub(crate) fn failed(error: E, connection: Arc<Connection>, taken: fn() -> E) -> Reply<T, E> {
        Reply::answered(Err(error), connection, taken)
    }

    /// A reply that has its answer already.
    pub(crate) fn answered(
        value: Result<T, E>,
        connection: Arc<Connection>,
        taken: fn() -> E,
    ) -> Reply<T, E> {
        let (sender, answer) = mpsc::sync_channel(1);
        // Room for one, and the receiver is here.
        let _ = sender.send(value);
        Reply::new(answer, connection, taken)
    }

    /// Takes the answer if it has arrived. It never waits.
    ///
    /// # Errors
    ///
    /// [`TryRecvError::Empty`] while there is none, and [`TryRecvError::Failed`] when the call failed, the server has
    /// ended ([`ErrorKind::Gone`]) or the answer was taken already (also `Gone`).
    pub fn try_recv(&self) -> Result<T, TryRecvError<E>> {
        match self.answer.try_recv() {
            Ok(answer) => answer.map_err(TryRecvError::Failed),
            Err(mpsc::TryRecvError::Empty) => Err(TryRecvError::Empty),
            Err(mpsc::TryRecvError::Disconnected) => Err(TryRecvError::Failed((self.taken)())),
        }
    }

    /// Waits for the answer, for `timeout` at most.
    ///
    /// # Errors
    ///
    /// [`RecvTimeoutError::Timeout`], and [`RecvTimeoutError::Failed`] as [`try_recv`](Self::try_recv).
    pub fn recv_timeout(&self, timeout: Duration) -> Result<T, RecvTimeoutError<E>> {
        match self.answer.recv_timeout(timeout) {
            Ok(answer) => answer.map_err(RecvTimeoutError::Failed),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(RecvTimeoutError::Timeout),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(RecvTimeoutError::Failed((self.taken)()))
            }
        }
    }

    /// Waits for the answer until `deadline` at most. One that has passed takes what has arrived.
    ///
    /// # Errors
    ///
    /// As [`recv_timeout`](Self::recv_timeout).
    pub fn recv_deadline(&self, deadline: Instant) -> Result<T, RecvTimeoutError<E>> {
        self.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    }

    /// Waits for the answer, however long it takes: for a plugin that hangs, until the server is killed.
    ///
    /// # Errors
    ///
    /// The call failed, the server has ended or the answer was taken already.
    pub fn recv(&self) -> Result<T, E> {
        self.answer.recv().unwrap_or_else(|_| Err((self.taken)()))
    }
}

impl<T, E> fmt::Debug for Reply<T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reply").finish_non_exhaustive()
    }
}

pub(crate) fn taken() -> Error {
    Error::new(ErrorKind::Gone, "reply: the answer was taken already")
}

/// [`taken`], for a call that consumed a value.
pub(crate) fn taken_failed<T>() -> Failed<Option<T>> {
    lost(taken())
}

/// The failure of a call that consumed a value which is gone.
pub(crate) fn lost<T>(error: Error) -> Failed<Option<T>> {
    Failed::new(None, error)
}

/// Why [`Reply::try_recv`] gave no value.
#[derive(Debug)]
pub enum TryRecvError<E = Error> {
    /// No answer yet.
    Empty,
    /// The call failed.
    Failed(E),
}

/// Why [`Reply::recv_timeout`] and [`Reply::recv_deadline`] gave no value.
#[derive(Debug)]
pub enum RecvTimeoutError<E = Error> {
    /// No answer in time. The call still runs, and the reply can be waited on again.
    Timeout,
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

impl<E: fmt::Display> fmt::Display for RecvTimeoutError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecvTimeoutError::Timeout => f.write_str("reply: no answer in time"),
            RecvTimeoutError::Failed(error) => error.fmt(f),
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

impl<E: error::Error> error::Error for RecvTimeoutError<E> {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            RecvTimeoutError::Timeout => None,
            RecvTimeoutError::Failed(error) => error.source(),
        }
    }
}

/// The call's own error, or [`ErrorKind::TimedOut`] for a wait that ran out, so that `?` works where an [`Error`] is
/// returned.
impl From<RecvTimeoutError> for Error {
    fn from(error: RecvTimeoutError) -> Error {
        match error {
            RecvTimeoutError::Timeout => timed_out(),
            RecvTimeoutError::Failed(error) => error,
        }
    }
}

/// Drops the value the call gave back, as `From<Failed<T>>` does.
impl<T> From<RecvTimeoutError<Failed<T>>> for Error {
    fn from(error: RecvTimeoutError<Failed<T>>) -> Error {
        match error {
            RecvTimeoutError::Timeout => timed_out(),
            RecvTimeoutError::Failed(failed) => failed.into(),
        }
    }
}

fn timed_out() -> Error {
    Error::new(ErrorKind::TimedOut, "reply: no answer in time")
}
