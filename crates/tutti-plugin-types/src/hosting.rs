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
//! assert_eq!(reply.wait()?, 440);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::any::Any;
use std::fmt;
use std::marker::PhantomData;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::sync::Arc;
use std::task::{Context, Poll};

use futures_channel::oneshot;

use crate::reply::{self, AnswerSource};
use crate::{Error, ErrorKind, Failed, Reply};

pub use crate::last_chosen::{Choice, LastChosen};

/// The error of a [`Reply`] whose answer can no longer come.
pub trait NoAnswer {
    /// That error.
    fn no_answer() -> Self;

    /// The error of a wait that was refused because the thread [never blocks](never_block).
    fn would_block() -> Self;
}

impl NoAnswer for Error {
    fn no_answer() -> Error {
        Error::new(ErrorKind::Gone, "reply: no answer will come")
    }

    fn would_block() -> Error {
        Error::new(
            ErrorKind::WrongThread,
            "reply: no wait on the thread that runs the in-app plugin server; await the reply or \
             call `try_wait`",
        )
    }
}

/// The value the call consumed is gone too.
impl<T> NoAnswer for Failed<Option<T>> {
    fn no_answer() -> Failed<Option<T>> {
        Failed::new(None, Error::no_answer())
    }

    fn would_block() -> Failed<Option<T>> {
        Failed::new(None, Error::would_block())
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
    let (sender, mut reply) = channel_or(E::no_answer);
    reply.set_would_block_error(E::would_block);
    (sender, reply)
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
/// assert_eq!(reply.wait(), Err("nobody will say".to_owned()));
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
/// assert_eq!(reply.wait()?, 440);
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
    let mut reply = Reply::with_source(AnswerSource::PollFn(Box::new(poll)), E::no_answer);
    reply.set_would_block_error(E::would_block);
    reply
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
/// assert_eq!(reply.wait().unwrap_err().kind(), ErrorKind::WrongThread);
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

/// Returns `reply` failing with `error` where a wait on it is refused (see [`never_block`]): for
/// a reply of [`channel_or`], whose error is not [`NoAnswer`].
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::hosting;
///
/// let _never = hosting::never_block();
/// let (_sender, reply) = hosting::channel_or::<u32, String>(|| "gone".to_owned());
/// let reply = hosting::with_would_block(reply, || "not here".to_owned());
/// assert_eq!(reply.wait(), Err("not here".to_owned()));
/// ```
pub fn with_would_block<T, E>(mut reply: Reply<T, E>, error: fn() -> E) -> Reply<T, E> {
    reply.set_would_block_error(error);
    reply
}

/// While this lives, no wait of a [`Reply`] on the thread that made it blocks: see
/// [Threads that never block](Reply#threads-that-never-block).
///
/// Made by [`never_block`].
#[derive(Debug)]
#[must_use = "the thread may block again once this is dropped"]
pub struct NeverBlock(PhantomData<*const ()>);

impl Drop for NeverBlock {
    fn drop(&mut self) {
        reply::allow_blocking_again();
    }
}

/// Keeps the calling thread from blocking in a wait, until the [`NeverBlock`] is dropped. For a
/// thread that answers come from.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use tutti_plugin_types::{ErrorKind, Reply, WaitTimeoutError, hosting};
///
/// let (reply_sender, mut reply): (_, Reply<u32>) = hosting::channel();
/// let _never = hosting::never_block();
/// let Err(WaitTimeoutError::Failed(error)) = reply.wait_timeout(Duration::from_secs(60)) else {
///     panic!("it waited");
/// };
/// assert_eq!(error.kind(), ErrorKind::WrongThread);
/// reply_sender.send(Ok(440));
/// assert_eq!(reply.wait()?, 440);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn never_block() -> NeverBlock {
    reply::forbid_blocking();
    NeverBlock(PhantomData)
}

/// Whether the calling thread can block in a wait: `false` while a [`NeverBlock`] of it lives, as
/// on the main thread of an app with a plugin server in it. For a type of your own that waits by
/// other means than a [`Reply`], so that it can refuse there too.
///
/// It says nothing of a reply that is answered on one thread only: ask that one with
/// [`Reply::blocking_error`].
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::hosting;
///
/// assert!(hosting::can_block());
/// let never = hosting::never_block();
/// assert!(!hosting::can_block());
/// // It is the thread's own: another can block.
/// assert!(std::thread::spawn(hosting::can_block).join().expect("asked"));
/// drop(never);
/// assert!(hosting::can_block());
/// ```
#[must_use]
pub fn can_block() -> bool {
    !reply::never_blocks()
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
