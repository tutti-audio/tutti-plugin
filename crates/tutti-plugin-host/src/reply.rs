use std::cell::Cell;
use std::fmt;
use std::marker::PhantomData;

use tutti_plugin_types::{Error, ErrorKind, TryRecvError};

/// The answer to a call that some plugins cannot answer at once.
///
/// A CLAP or a VST 3 plugin has answered when the call returns, so the first [`try_recv`](Self::try_recv) gives the
/// answer. Other formats load a plugin while your event loop runs: write your app as if any plugin may take its time,
/// by keeping the reply and checking it again.
///
/// There is no call that waits. The plugin may need the main thread to finish, and that is the thread that would wait.
///
/// # Examples
///
/// ```no_run
/// use tutti_plugin_host::{Plugin, Reply, TryRecvError};
///
/// /// Called once per frame of the user interface, while a plugin loads.
/// fn check(loading: &mut Option<Reply<Plugin>>) {
///     let Some(reply) = loading else { return };
///     match reply.try_recv() {
///         Ok(plugin) => println!("loaded {}", plugin.name()),
///         Err(TryRecvError::Empty) => return,
///         Err(TryRecvError::Failed(error)) => println!("failed: {error}"),
///     }
///     *loading = None;
/// }
/// ```
#[must_use = "what the plugin answers is only seen through the reply"]
pub struct Reply<T> {
    answer: Cell<Option<Result<T, Error>>>,
    /// An answer is made and taken on the main thread.
    _main_thread: PhantomData<*const ()>,
}

impl<T> Reply<T> {
    /// A reply that has its answer already.
    pub(crate) fn answered(answer: Result<T, Error>) -> Reply<T> {
        Reply {
            answer: Cell::new(Some(answer)),
            _main_thread: PhantomData,
        }
    }

    /// Returns the answer if it has arrived.
    ///
    /// # Errors
    ///
    /// - [`TryRecvError::Empty`]: there is no answer yet.
    /// - [`TryRecvError::Failed`]: the call failed. The error is [`ErrorKind::Gone`] if you already took the answer.
    pub fn try_recv(&self) -> Result<T, TryRecvError> {
        let taken = || {
            Err(Error::new(
                ErrorKind::Gone,
                "reply: the answer was taken already",
            ))
        };
        self.answer
            .take()
            .unwrap_or_else(taken)
            .map_err(TryRecvError::Failed)
    }
}

impl<T> fmt::Debug for Reply<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reply").finish_non_exhaustive()
    }
}
