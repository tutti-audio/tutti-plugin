//! How a host of plugins makes a [`Reply`]. An app that uses a host needs none of this.
//!
//! # Examples
//!
//! The host keeps the sending end and gives its caller the reply:
//!
//! ```
//! use tutti_plugin_types::hosting;
//! use tutti_plugin_types::Reply;
//!
//! let (reply_sender, reply): (_, Reply<u32>) = hosting::channel();
//! reply_sender.send(Ok(440));
//! assert_eq!(reply.recv()?, 440);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::any::Any;
use std::fmt;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::sync::Arc;
use std::task::{Context, Poll};

use futures_channel::oneshot;

use crate::reply::AnswerSource;
use crate::{Error, ErrorKind, Failed, Reply};

/// The error of a [`Reply`] whose answer can no longer come.
pub trait NoAnswer {
    /// That error.
    fn no_answer() -> Self;
}

impl NoAnswer for Error {
    fn no_answer() -> Error {
        Error::new(ErrorKind::Gone, "reply: no answer will come")
    }
}

/// The value the call consumed is gone too.
impl<T> NoAnswer for Failed<Option<T>> {
    fn no_answer() -> Failed<Option<T>> {
        Failed::new(None, Error::no_answer())
    }
}

/// The sending end of a [`Reply`], made by [`channel`].
///
/// Dropped without a call to [`send`](Self::send), it fails its reply with
/// [`ErrorKind::Gone`].
pub struct ReplySender<T, E = Error> {
    sender: oneshot::Sender<Result<T, E>>,
}

impl<T, E> ReplySender<T, E> {
    /// Gives the reply its answer. It is dropped if the reply was.
    ///
    /// See the [module's examples](self#examples).
    pub fn send(self, answer: Result<T, E>) {
        // It comes back when the reply was dropped.
        drop(self.sender.send(answer));
    }
}

// The sender's state is atomics and locks that are only ever tried, which a panic leaves as they are.
impl<T, E> UnwindSafe for ReplySender<T, E> {}
impl<T, E> RefUnwindSafe for ReplySender<T, E> {}

impl<T, E> fmt::Debug for ReplySender<T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplySender").finish_non_exhaustive()
    }
}

/// Returns a reply whose answer is sent through the [`ReplySender`].
///
/// See the [module's examples](self#examples).
pub fn channel<T, E>() -> (ReplySender<T, E>, Reply<T, E>)
where
    E: NoAnswer,
{
    channel_or(E::no_answer)
}

/// Returns a reply as [`channel`] does, which fails with `gone` when no answer will come: for an
/// error that is not [`NoAnswer`], such as one of another crate.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::hosting;
///
/// let (reply_sender, reply) = hosting::channel_or::<u32, String>(|| "nobody will say".to_owned());
/// drop(reply_sender);
/// assert_eq!(reply.recv(), Err("nobody will say".to_owned()));
/// ```
pub fn channel_or<T, E>(no_answer: fn() -> E) -> (ReplySender<T, E>, Reply<T, E>) {
    let (sender, receiver) = oneshot::channel();
    (
        ReplySender { sender },
        Reply::with_source(AnswerSource::Channel(receiver), no_answer),
    )
}

/// Returns a reply that asks `poll` for its answer, as [`Future::poll`] does: `poll` keeps the
/// waker it is given and wakes it when there is something to look at.
///
/// # Examples
///
/// ```
/// use std::task::Poll;
/// use tutti_plugin_types::{Reply, hosting};
///
/// let mut left = 1;
/// let reply: Reply<u32> = hosting::from_poll(move |cx| {
///     if left == 0 {
///         return Poll::Ready(Ok(440));
///     }
///     left -= 1;
///     cx.waker().wake_by_ref();
///     Poll::Pending
/// });
/// assert_eq!(reply.recv()?, 440);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`Future::poll`]: std::future::Future::poll
pub fn from_poll<T, E>(
    poll: impl FnMut(&mut Context<'_>) -> Poll<Result<T, E>> + Send + 'static,
) -> Reply<T, E>
where
    E: NoAnswer,
{
    Reply::with_source(AnswerSource::PollFn(Box::new(poll)), E::no_answer)
}

/// Returns a reply as [`from_poll`] does, for an answer that comes on the thread that calls this
/// and only while its run loop turns. See [Replies of one thread](Reply#replies-of-one-thread).
///
/// # Examples
///
/// ```
/// use std::task::Poll;
/// use tutti_plugin_types::{ErrorKind, Reply, hosting};
///
/// let reply: Reply<u32> = hosting::on_this_thread(|_| Poll::Pending);
/// // Blocking would keep the answer from coming.
/// assert_eq!(reply.recv().unwrap_err().kind(), ErrorKind::WrongThread);
/// ```
pub fn on_this_thread<T>(
    poll: impl FnMut(&mut Context<'_>) -> Poll<Result<T, Error>> + Send + 'static,
) -> Reply<T> {
    let mut reply = from_poll(poll);
    reply.bind_to_this_thread(
        || {
            Error::new(
                ErrorKind::WrongThread,
                "reply: it is answered on the plugin's main thread only",
            )
        },
        || {
            Error::new(
                ErrorKind::WrongThread,
                "reply: its answer comes while this thread's run loop turns, so it cannot block",
            )
        },
    );
    reply
}

/// Returns `reply` keeping `owner` alive as long as itself, beside what it keeps already: the
/// connection an answer comes on, for example.
///
/// # Examples
///
/// ```
/// use std::sync::Arc;
/// use tutti_plugin_types::{Reply, hosting};
///
/// let connection = Arc::new(());
/// let reply: Reply<u32> = hosting::with_owner(Reply::ready(Ok(1)), connection.clone());
/// assert_eq!(Arc::strong_count(&connection), 2);
/// drop(reply);
/// assert_eq!(Arc::strong_count(&connection), 1);
/// ```
pub fn with_owner<T, E>(mut reply: Reply<T, E>, owner: Arc<dyn Any + Send + Sync>) -> Reply<T, E> {
    reply.add_owner(owner);
    reply
}
