use std::any::Any;
use std::error;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread, ThreadId};
use std::time::{Duration, Instant};

use futures_channel::oneshot;

use crate::hosting::NoAnswer;
use crate::{Error, ErrorKind, Failed};

/// An answer that has not arrived yet.
///
/// A reply is a [`Future`], so you can await it in any executor. Without one, wait for it with
/// [`recv`](Self::recv) or [`recv_timeout`](Self::recv_timeout), or look for it now and then with
/// [`try_recv`](Self::try_recv). It works like the receiving end of a
/// [channel](std::sync::mpsc) that carries one value.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use tutti_plugin_types::Reply;
///
/// let mut reply: Reply<u32> = Reply::ready(Ok(440));
/// assert_eq!(reply.recv_timeout(Duration::from_secs(1))?, 440);
/// assert!(reply.try_recv().is_err()); // taken
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// A host makes replies with [`hosting`](crate::hosting).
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
/// dropped when it comes. A plugin nobody takes is closed. A function that gives a reply says so
/// where dropping it does cancel something, as `Server::spawn` does.
///
/// # Replies of one thread
///
/// Some replies of a plugin in your own process are answered on one thread only, the plugin's
/// main thread, while its run loop turns: an Audio Unit that loads, or whose window opens. Looked
/// at from another thread they fail with [`ErrorKind::WrongThread`] and stay as they were. On
/// that thread, [`recv`](Self::recv) fails at once with the same kind, as blocking would keep the
/// answer from coming: await the reply, or look with [`try_recv`](Self::try_recv).
/// [`recv_timeout`](Self::recv_timeout) and [`recv_deadline`](Self::recv_deadline) block too, so
/// they only ever time out.
#[must_use = "what is answered is only seen through the reply"]
pub struct Reply<T, E = Error> {
    source: Mutex<AnswerSource<T, E>>,
    /// The error when no answer will come.
    no_answer_error: fn() -> E,
    /// The waker of the last poll: what a look polls with, so as not to take its place.
    waker: Option<Waker>,
    /// The one thread it is answered on, if only one.
    thread_binding: Option<ThreadBinding<E>>,
    /// What lives as long as the reply.
    owners: Vec<Arc<dyn Any + Send + Sync>>,
}

/// The thread a reply is answered on, and its errors.
#[derive(Clone, Copy)]
struct ThreadBinding<E> {
    thread: ThreadId,
    /// The error for a call from another thread.
    wrong_thread_error: fn() -> E,
    /// Waited for by blocking.
    would_block_error: fn() -> E,
}

pub(crate) type PollFn<T, E> = Box<dyn FnMut(&mut Context<'_>) -> Poll<Result<T, E>> + Send>;

pub(crate) enum AnswerSource<T, E> {
    Ready(Result<T, E>),
    /// The receiving end of a [`ReplySender`](crate::hosting::ReplySender).
    Channel(oneshot::Receiver<Result<T, E>>),
    PollFn(PollFn<T, E>),
    AlreadyTaken,
}

/// Wakes the thread that waits in a `recv` method.
struct UnparkThread(Thread);

impl Wake for UnparkThread {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

impl<T, E> Reply<T, E> {
    pub(crate) fn with_source(
        source: AnswerSource<T, E>,
        no_answer_error: fn() -> E,
    ) -> Reply<T, E> {
        Reply {
            source: Mutex::new(source),
            no_answer_error,
            waker: None,
            thread_binding: None,
            owners: Vec::new(),
        }
    }

    pub(crate) fn add_owner(&mut self, owner: Arc<dyn Any + Send + Sync>) {
        self.owners.push(owner);
    }

    /// Answered on the thread that calls this, by a source that needs that thread's run loop.
    pub(crate) fn bind_to_this_thread(
        &mut self,
        wrong_thread_error: fn() -> E,
        would_block_error: fn() -> E,
    ) {
        self.thread_binding = Some(ThreadBinding {
            thread: thread::current().id(),
            wrong_thread_error,
            would_block_error,
        });
    }

    /// Returns a reply that has its answer already.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_types::Reply;
    ///
    /// let mut reply: Reply<u32> = Reply::ready(Ok(440));
    /// assert_eq!(reply.try_recv()?, 440);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn ready(answer: Result<T, E>) -> Reply<T, E>
    where
        E: NoAnswer,
    {
        Reply::with_source(AnswerSource::Ready(answer), E::no_answer)
    }

    /// Takes the answer if it is there, and has `cx` woken when it may be.
    fn poll_answer(&mut self, cx: &mut Context<'_>) -> Poll<Result<T, E>> {
        if let Some(thread_binding) = &self.thread_binding
            && thread_binding.thread != thread::current().id()
        {
            return Poll::Ready(Err((thread_binding.wrong_thread_error)()));
        }
        let no_answer_error = self.no_answer_error;
        let source = self
            .source
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        match std::mem::replace(source, AnswerSource::AlreadyTaken) {
            AnswerSource::Ready(answer) => Poll::Ready(answer),
            AnswerSource::Channel(mut receiver) => match Pin::new(&mut receiver).poll(cx) {
                Poll::Ready(answer) => {
                    Poll::Ready(answer.unwrap_or_else(|_| Err(no_answer_error())))
                }
                Poll::Pending => {
                    *source = AnswerSource::Channel(receiver);
                    Poll::Pending
                }
            },
            AnswerSource::PollFn(mut poll) => {
                let polled = poll(cx);
                if polled.is_pending() {
                    *source = AnswerSource::PollFn(poll);
                }
                polled
            }
            AnswerSource::AlreadyTaken => Poll::Ready(Err(no_answer_error())),
        }
    }

    /// Returns the answer if it has arrived. It never waits, and the task that last polled the
    /// reply is still the one woken.
    ///
    /// # Errors
    ///
    /// - [`TryRecvError::Empty`]: there is no answer yet.
    /// - [`TryRecvError::Failed`]: the call failed, or [no answer will
    ///   come](Self#when-no-answer-will-come).
    pub fn try_recv(&mut self) -> Result<T, TryRecvError<E>> {
        let is_on_answer_thread = match &self.thread_binding {
            Some(thread_binding) => thread_binding.thread == thread::current().id(),
            None => true,
        };
        let source = self
            .source
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        // A look at a channel registers nothing.
        if is_on_answer_thread && let AnswerSource::Channel(receiver) = source {
            let answer = match receiver.try_recv() {
                Ok(None) => return Err(TryRecvError::Empty),
                Ok(Some(answer)) => answer,
                Err(_) => Err((self.no_answer_error)()),
            };
            *source = AnswerSource::AlreadyTaken;
            return answer.map_err(TryRecvError::Failed);
        }
        let waker = self.waker.clone().unwrap_or_else(|| Waker::noop().clone());
        match self.poll_answer(&mut Context::from_waker(&waker)) {
            Poll::Ready(answer) => answer.map_err(TryRecvError::Failed),
            Poll::Pending => Err(TryRecvError::Empty),
        }
    }

    fn block_until(&mut self, deadline: Option<Instant>) -> Option<Result<T, E>> {
        let waker = Waker::from(Arc::new(UnparkThread(thread::current())));
        let mut cx = Context::from_waker(&waker);
        loop {
            if let Poll::Ready(answer) = self.poll_answer(&mut cx) {
                return Some(answer);
            }
            match deadline {
                None => thread::park(),
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        // This wait took a polling task's place: it polls again, and has it back.
                        if let Some(task) = &self.waker {
                            task.wake_by_ref();
                        }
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
    pub fn recv_timeout(&mut self, timeout: Duration) -> Result<T, RecvTimeoutError<E>> {
        match self.block_until(Instant::now().checked_add(timeout)) {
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
    /// let mut first: Reply<u32> = Reply::ready(Ok(1));
    /// let mut second: Reply<u32> = Reply::ready(Ok(2));
    /// assert_eq!(first.recv_deadline(deadline)? + second.recv_deadline(deadline)?, 3);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn recv_deadline(&mut self, deadline: Instant) -> Result<T, RecvTimeoutError<E>> {
        match self.block_until(Some(deadline)) {
            Some(answer) => answer.map_err(RecvTimeoutError::Failed),
            None => Err(RecvTimeoutError::Timeout),
        }
    }

    /// Waits for the answer, however long it takes.
    ///
    /// # Errors
    ///
    /// The call failed, [no answer will come](Self#when-no-answer-will-come), or waiting would
    /// keep the answer from coming: see [Replies of one thread](Self#replies-of-one-thread).
    pub fn recv(mut self) -> Result<T, E> {
        if let Some(thread_binding) = &self.thread_binding {
            let would_block_error = thread_binding.would_block_error;
            return match self.poll_answer(&mut Context::from_waker(Waker::noop())) {
                Poll::Ready(answer) => answer,
                Poll::Pending => Err(would_block_error()),
            };
        }
        match self.block_until(None) {
            Some(answer) => answer,
            None => Err((self.no_answer_error)()),
        }
    }
}

/// A reply is never pinned to its value.
impl<T, E> Unpin for Reply<T, E> {}

impl<T, E> Future for Reply<T, E> {
    type Output = Result<T, E>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<T, E>> {
        let reply = self.get_mut();
        match &mut reply.waker {
            Some(waker) => waker.clone_from(cx.waker()),
            none => *none = Some(cx.waker().clone()),
        }
        reply.poll_answer(cx)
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
