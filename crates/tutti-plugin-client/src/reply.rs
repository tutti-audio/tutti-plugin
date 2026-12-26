use std::error;
use std::fmt;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use tutti_plugin_types::{Error, ErrorKind, Failed, TryRecvError};

use crate::connection::Connection;

/// An answer that has not arrived from the server yet.
///
/// Wait for it with [`recv_timeout`](Self::recv_timeout), or check for it now and then with
/// [`try_recv`](Self::try_recv). It works like the receiving end of a [channel](std::sync::mpsc)
/// that carries one value.
///
/// # Examples
///
/// ```no_run
/// use std::time::Duration;
///
/// use tutti_plugin_client::{Plugin, TryRecvError};
///
/// # fn example(plugin: &mut Plugin) -> Result<(), Box<dyn std::error::Error>> {
/// // Wait for the answer, for ten seconds at most.
/// let ports = plugin.ports().recv_timeout(Duration::from_secs(10))?;
///
/// // Or check whether it is there, for example once per frame of your user interface.
/// let reply = plugin.params();
/// match reply.try_recv() {
///     Ok(params) => println!("{} parameters", params.len()),
///     Err(TryRecvError::Empty) => println!("not yet"),
///     Err(TryRecvError::Failed(error)) => println!("failed: {error}"),
/// }
/// # let _ = ports;
/// # Ok(())
/// # }
/// ```
///
/// # Details
///
/// - After a timeout you can wait again. The answer is not lost.
/// - If you drop a reply, its answer is dropped too. A plugin nobody takes is closed.
/// - The host's notify function runs when an answer arrives. A call that fails at once already has
///   its answer and does not run it, so check a new reply once before you wait for the notify
///   function.
/// - Answers arrive in the order you asked, with these exceptions.
///   [`Controller::deactivate`](crate::Controller::deactivate) and
///   [`Controller::close`](crate::Controller::close) first wait for the audio to stop. An Audio
///   Unit takes a while to load and to open its editor, and calls you make after that may be
///   answered first: wait for the editor to open before you ask for its size.
/// - A reply keeps its server running.
#[must_use = "what the server answers is only seen through the reply"]
pub struct Reply<T, E = Error> {
    answer: Receiver<Result<T, E>>,
    /// The error of an answer that was taken already.
    taken: fn() -> E,
    _connection: Arc<Connection>,
}

/// The error of a reply whose answer was taken already.
pub trait Taken {
    /// That error.
    fn taken() -> Self;
}

impl Taken for Error {
    fn taken() -> Error {
        Error::new(ErrorKind::Gone, "reply: the answer was taken already")
    }
}

/// The value the call consumed is gone.
impl<T> Taken for Failed<Option<T>> {
    fn taken() -> Failed<Option<T>> {
        lost(Error::taken())
    }
}

impl<T, E: Taken> Reply<T, E> {
    pub(crate) fn new(answer: Receiver<Result<T, E>>, connection: Arc<Connection>) -> Reply<T, E> {
        Reply {
            answer,
            taken: E::taken,
            _connection: connection,
        }
    }

    /// A call that failed before the server was asked.
    pub(crate) fn failed(error: E, connection: Arc<Connection>) -> Reply<T, E> {
        Reply::answered(Err(error), connection)
    }

    /// A reply that has its answer already.
    pub(crate) fn answered(value: Result<T, E>, connection: Arc<Connection>) -> Reply<T, E> {
        let (sender, answer) = mpsc::sync_channel(1);
        // Room for one, and the receiver is here.
        let _ = sender.send(value);
        Reply::new(answer, connection)
    }
}

impl<T, E> Reply<T, E> {
    /// Returns the answer if it has arrived. It never waits.
    ///
    /// # Errors
    ///
    /// - [`TryRecvError::Empty`]: there is no answer yet.
    /// - [`TryRecvError::Failed`]: the call failed. The error is [`ErrorKind::Gone`] if the server
    ///   has ended or you already took the answer.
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
    /// - [`RecvTimeoutError::Timeout`]: there was no answer in time. You can wait again.
    /// - [`RecvTimeoutError::Failed`]: the call failed, as for [`try_recv`](Self::try_recv).
    ///
    /// See [`Reply`]'s [examples](Reply#examples).
    pub fn recv_timeout(&self, timeout: Duration) -> Result<T, RecvTimeoutError<E>> {
        match self.answer.recv_timeout(timeout) {
            Ok(answer) => answer.map_err(RecvTimeoutError::Failed),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(RecvTimeoutError::Timeout),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(RecvTimeoutError::Failed((self.taken)()))
            }
        }
    }

    /// Waits for the answer until `deadline` at most.
    ///
    /// If `deadline` has passed already, this returns an answer that has arrived.
    ///
    /// # Errors
    ///
    /// The same as [`recv_timeout`](Self::recv_timeout).
    ///
    /// # Examples
    ///
    /// One deadline for several answers:
    ///
    /// ```no_run
    /// use std::time::{Duration, Instant};
    ///
    /// use tutti_plugin_client::Plugin;
    ///
    /// fn ask(plugin: &mut Plugin) -> Result<(), Box<dyn std::error::Error>> {
    ///     let deadline = Instant::now() + Duration::from_secs(10);
    ///     let ports = plugin.ports();
    ///     let params = plugin.params();
    ///     let ports = ports.recv_deadline(deadline)?;
    ///     let params = params.recv_deadline(deadline)?;
    ///     println!("{} outputs, {} parameters", ports.audio_outputs.len(), params.len());
    ///     Ok(())
    /// }
    /// ```
    pub fn recv_deadline(&self, deadline: Instant) -> Result<T, RecvTimeoutError<E>> {
        self.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    }

    /// Waits for the answer, however long it takes.
    ///
    /// If the plugin hangs, this waits until the server is [killed](crate::Server::kill). Use
    /// [`recv_timeout`](Self::recv_timeout) unless you can do that from another thread.
    ///
    /// # Errors
    ///
    /// The call failed, the server has ended, or you already took the answer.
    pub fn recv(&self) -> Result<T, E> {
        self.answer.recv().unwrap_or_else(|_| Err((self.taken)()))
    }
}

impl<T, E> fmt::Debug for Reply<T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reply").finish_non_exhaustive()
    }
}

/// The error of an answer to another call than `call`.
pub(crate) fn another(call: &str) -> Error {
    Error::new(
        ErrorKind::Malformed,
        format!("{call}: another call's answer"),
    )
}

/// The failure of a call that consumed a value which is gone.
pub(crate) fn lost<T>(error: Error) -> Failed<Option<T>> {
    Failed::new(None, error)
}

/// Why [`Reply::recv_timeout`] and [`Reply::recv_deadline`] gave no value.
#[derive(Debug)]
pub enum RecvTimeoutError<E = Error> {
    /// No answer in time. The call still runs, and the reply can be waited on again.
    Timeout,
    /// The call failed.
    Failed(E),
}

impl<E: fmt::Display> fmt::Display for RecvTimeoutError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecvTimeoutError::Timeout => f.write_str("reply: no answer in time"),
            RecvTimeoutError::Failed(error) => error.fmt(f),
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

/// The call's own error, or [`ErrorKind::TimedOut`] for a wait that ran out, so that `?` works
/// where an [`Error`] is returned.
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
