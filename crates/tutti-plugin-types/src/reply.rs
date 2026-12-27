use std::any::Any;
use std::error;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use crate::{Error, ErrorKind, Failed};

/// An answer that has not arrived yet.
///
/// A reply is a [`Future`], so you can await it in any executor. Without one, wait for it with
/// [`recv_timeout`](Self::recv_timeout), or look for it now and then with
/// [`try_recv`](Self::try_recv). It works like the receiving end of a
/// [channel](std::sync::mpsc) that carries one value.
///
/// # Examples
///
/// The other side sends one value:
///
/// ```
/// use std::time::Duration;
/// use tutti_plugin_types::Reply;
///
/// let (replier, reply) = Reply::<u32>::channel();
/// assert!(reply.try_recv().is_err()); // nothing yet
///
/// replier.send(Ok(440));
/// assert_eq!(reply.recv_timeout(Duration::from_secs(1))?, 440);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # When no answer will come
///
/// A reply fails with one error, of the kind [`ErrorKind::Gone`], whenever its answer can no
/// longer come: the plugin's server ended or was killed for hanging, the handle that was to answer
/// was dropped, or you took the answer already.
///
/// # Dropping
///
/// Dropping a reply is harmless and cancels nothing: the call still runs, and its answer is
/// dropped when it comes. A plugin nobody takes is closed.
#[must_use = "what is answered is only seen through the reply"]
pub struct Reply<T, E = Error> {
    source: Mutex<Source<T, E>>,
    /// The error when no answer will come.
    gone: fn() -> E,
    /// What lives as long as the reply.
    owner: Option<Arc<dyn Any + Send + Sync>>,
}

type PollAnswer<T, E> = Box<dyn FnMut(&mut Context<'_>) -> Poll<Result<T, E>> + Send>;

enum Source<T, E> {
    Ready(Result<T, E>),
    Pending(PollAnswer<T, E>),
    Taken,
}

/// The error of a [`Reply`] whose answer can no longer come.
pub trait Gone {
    /// That error.
    fn gone() -> Self;
}

impl Gone for Error {
    fn gone() -> Error {
        Error::new(ErrorKind::Gone, "reply: no answer will come")
    }
}

/// The value the call consumed is gone too.
impl<T> Gone for Failed<Option<T>> {
    fn gone() -> Failed<Option<T>> {
        Failed::new(None, Error::gone())
    }
}

/// What a [`Replier`] and its reply share.
struct Mailbox<T, E> {
    answer: Option<Result<T, E>>,
    waker: Option<Waker>,
    is_closed: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The sending end of a [`Reply`], made by [`Reply::channel`].
///
/// Dropped without a call to [`send`](Self::send), it fails its reply with
/// [`ErrorKind::Gone`].
pub struct Replier<T, E = Error> {
    mailbox: Arc<Mutex<Mailbox<T, E>>>,
}

impl<T, E> Replier<T, E> {
    /// Gives the reply its answer. It is dropped if the reply was.
    pub fn send(self, answer: Result<T, E>) {
        lock(&self.mailbox).answer = Some(answer);
        // The drop wakes.
    }
}

impl<T, E> Drop for Replier<T, E> {
    fn drop(&mut self) {
        let waker = {
            let mut mailbox = lock(&self.mailbox);
            mailbox.is_closed = true;
            mailbox.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T, E> fmt::Debug for Replier<T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Replier").finish_non_exhaustive()
    }
}

/// Wakes the thread that waits in a `recv` method.
struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

impl<T, E> Reply<T, E> {
    /// Returns a reply whose answer is sent through the [`Replier`].
    ///
    /// See [`Reply`]'s [examples](Reply#examples).
    pub fn channel() -> (Replier<T, E>, Reply<T, E>)
    where
        T: Send + 'static,
        E: Gone + Send + 'static,
    {
        Reply::channel_or(E::gone)
    }

    /// Returns a reply as [`channel`](Self::channel) does, which fails with `gone` when no answer
    /// will come: for an error that is not [`Gone`], such as one of another crate.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_types::Reply;
    ///
    /// let (replier, reply) = Reply::<u32, String>::channel_or(|| "nobody will say".to_owned());
    /// drop(replier);
    /// assert_eq!(reply.recv(), Err("nobody will say".to_owned()));
    /// ```
    pub fn channel_or(gone: fn() -> E) -> (Replier<T, E>, Reply<T, E>)
    where
        T: Send + 'static,
        E: Send + 'static,
    {
        let mailbox = Arc::new(Mutex::new(Mailbox {
            answer: None,
            waker: None,
            is_closed: false,
        }));
        let replier = Replier {
            mailbox: Arc::clone(&mailbox),
        };
        let poll = move |cx: &mut Context<'_>| {
            let mut mailbox = lock(&mailbox);
            match mailbox.answer.take() {
                Some(answer) => Poll::Ready(answer),
                None if mailbox.is_closed => Poll::Ready(Err(gone())),
                None => {
                    mailbox.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        };
        (
            replier,
            Reply::with_source(Source::Pending(Box::new(poll)), gone),
        )
    }

    fn with_source(source: Source<T, E>, gone: fn() -> E) -> Reply<T, E> {
        Reply {
            source: Mutex::new(source),
            gone,
            owner: None,
        }
    }

    /// Returns a reply that has its answer already.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_types::Reply;
    ///
    /// let reply: Reply<u32> = Reply::ready(Ok(440));
    /// assert_eq!(reply.try_recv()?, 440);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn ready(answer: Result<T, E>) -> Reply<T, E>
    where
        E: Gone,
    {
        Reply::with_source(Source::Ready(answer), E::gone)
    }

    /// Returns a reply that asks `poll` for its answer, as [`Future::poll`] does: `poll` keeps the
    /// waker it is given and wakes it when there is something to look at.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::task::Poll;
    /// use tutti_plugin_types::Reply;
    ///
    /// let mut left = 1;
    /// let reply: Reply<u32> = Reply::from_poll(move |cx| {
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
    pub fn from_poll(
        poll: impl FnMut(&mut Context<'_>) -> Poll<Result<T, E>> + Send + 'static,
    ) -> Reply<T, E>
    where
        E: Gone,
    {
        Reply::with_source(Source::Pending(Box::new(poll)), E::gone)
    }

    /// Keeps `owner` alive as long as the reply, such as the connection the answer comes on.
    pub fn with_owner(mut self, owner: Arc<dyn Any + Send + Sync>) -> Reply<T, E> {
        self.owner = Some(owner);
        self
    }

    fn poll_source(
        source: &mut Source<T, E>,
        gone: fn() -> E,
        cx: &mut Context<'_>,
    ) -> Poll<Result<T, E>> {
        match std::mem::replace(source, Source::Taken) {
            Source::Ready(answer) => Poll::Ready(answer),
            Source::Pending(mut poll) => {
                let polled = poll(cx);
                if polled.is_pending() {
                    *source = Source::Pending(poll);
                }
                polled
            }
            Source::Taken => Poll::Ready(Err(gone())),
        }
    }

    fn poll_now(&self, cx: &mut Context<'_>) -> Poll<Result<T, E>> {
        Self::poll_source(&mut lock(&self.source), self.gone, cx)
    }

    /// Returns the answer if it has arrived. It never waits.
    ///
    /// # Errors
    ///
    /// - [`TryRecvError::Empty`]: there is no answer yet.
    /// - [`TryRecvError::Failed`]: the call failed, or [no answer will
    ///   come](Self#when-no-answer-will-come).
    pub fn try_recv(&self) -> Result<T, TryRecvError<E>> {
        match self.poll_now(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(answer) => answer.map_err(TryRecvError::Failed),
            Poll::Pending => Err(TryRecvError::Empty),
        }
    }

    fn wait(&self, deadline: Option<Instant>) -> Option<Result<T, E>> {
        let waker = Waker::from(Arc::new(Unpark(thread::current())));
        let mut cx = Context::from_waker(&waker);
        loop {
            if let Poll::Ready(answer) = self.poll_now(&mut cx) {
                return Some(answer);
            }
            match deadline {
                None => thread::park(),
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return None;
                    }
                    thread::park_timeout(left);
                }
            }
        }
    }

    /// Waits for the answer, for `timeout` at most.
    ///
    /// # Errors
    ///
    /// - [`RecvTimeoutError::Timeout`]: there was no answer in time. You can wait again.
    /// - [`RecvTimeoutError::Failed`]: as for [`try_recv`](Self::try_recv).
    ///
    /// See [`Reply`]'s [examples](Reply#examples).
    pub fn recv_timeout(&self, timeout: Duration) -> Result<T, RecvTimeoutError<E>> {
        match self.wait(Instant::now().checked_add(timeout)) {
            Some(answer) => answer.map_err(RecvTimeoutError::Failed),
            None => Err(RecvTimeoutError::Timeout),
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
    /// ```
    /// use std::time::{Duration, Instant};
    /// use tutti_plugin_types::{Error, Reply};
    ///
    /// let deadline = Instant::now() + Duration::from_secs(1);
    /// let first: Reply<u32> = Reply::ready(Ok(1));
    /// let second: Reply<u32> = Reply::ready(Ok(2));
    /// assert_eq!(first.recv_deadline(deadline)? + second.recv_deadline(deadline)?, 3);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn recv_deadline(&self, deadline: Instant) -> Result<T, RecvTimeoutError<E>> {
        match self.wait(Some(deadline)) {
            Some(answer) => answer.map_err(RecvTimeoutError::Failed),
            None => Err(RecvTimeoutError::Timeout),
        }
    }

    /// Waits for the answer, however long it takes.
    ///
    /// # Errors
    ///
    /// The call failed, or [no answer will come](Self#when-no-answer-will-come).
    pub fn recv(&self) -> Result<T, E> {
        match self.wait(None) {
            Some(answer) => answer,
            None => Err((self.gone)()),
        }
    }
}

/// A reply is never pinned to its value.
impl<T, E> Unpin for Reply<T, E> {}

impl<T, E> Future for Reply<T, E> {
    type Output = Result<T, E>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<T, E>> {
        let gone = self.gone;
        let source = self
            .source
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        Self::poll_source(source, gone, cx)
    }
}

impl<T, E> fmt::Debug for Reply<T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reply").finish_non_exhaustive()
    }
}

/// Why [`Reply::try_recv`] gave no value.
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
