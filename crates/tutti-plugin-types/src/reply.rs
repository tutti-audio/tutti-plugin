use std::any::Any;
use std::cell::Cell;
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
/// [`wait`](Self::wait) or [`wait_timeout`](Self::wait_timeout), or look for it now and then with
/// [`try_wait`](Self::try_wait), as for a [child process](std::process::Child::wait).
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use tutti_plugin_types::Reply;
///
/// let mut reply: Reply<u32> = Reply::ready(Ok(440));
/// assert_eq!(reply.wait_timeout(Duration::from_secs(1))?, 440);
/// assert!(reply.try_wait().is_err()); // taken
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
/// that thread, [`wait`](Self::wait) fails at once with the same kind, as blocking would keep the
/// answer from coming: await the reply, or look with [`try_wait`](Self::try_wait).
/// [`wait_timeout`](Self::wait_timeout) and [`wait_deadline`](Self::wait_deadline) block too, so
/// they only ever time out.
///
/// On Windows, do not block on the thread that runs your windows for a reply of a plugin in
/// another process. A plugin's window inside one of yours sends that thread messages and waits for
/// them, so both can wait for ever. Await the reply or look with [`try_wait`](Self::try_wait)
/// there, or wait on another thread.
///
/// # Threads that never block
///
/// A thread that answers come from must not wait for one: the main thread of an app with a plugin
/// server in it. On such a thread, [`wait`](Self::wait), [`wait_timeout`](Self::wait_timeout) and
/// [`wait_deadline`](Self::wait_deadline) return an answer that is there, and with none fail at
/// once with [`ErrorKind::WrongThread`], whichever plugin the reply is of and however it is put
/// together. A reply whose timed wait failed so is as it was. Await the reply or look with
/// [`try_wait`](Self::try_wait) there, or wait on another thread.
///
/// [`wait`](Self::wait) takes the reply, so what only the reply would give back is lost with a
/// refused one: the plugin after an activation, a deactivation or a close, and for a
/// `CloseError` of ARA the document.
#[must_use = "what is answered is only seen through the reply"]
pub struct Reply<T, E = Error> {
    source: Mutex<AnswerSource<T, E>>,
    /// The error when no answer will come.
    no_answer_error: fn() -> E,
    /// The error of a wait on a thread that never blocks.
    would_block_error: fn() -> E,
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

thread_local! {
    /// How many [`NeverBlock`](crate::hosting::NeverBlock) of this thread live.
    static NEVER_BLOCKS: Cell<usize> = const { Cell::new(0) };
}

pub(crate) fn never_blocks() -> bool {
    NEVER_BLOCKS
        .try_with(|count| count.get() > 0)
        .unwrap_or(false)
}

pub(crate) fn forbid_blocking() {
    NEVER_BLOCKS.set(NEVER_BLOCKS.get() + 1);
}

pub(crate) fn allow_blocking_again() {
    // Gone only as the thread ends, when nothing waits.
    let _ = NEVER_BLOCKS.try_with(|count| count.set(count.get().saturating_sub(1)));
}

/// Wakes the thread that waits.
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
            would_block_error: no_answer_error,
            waker: None,
            thread_binding: None,
            owners: Vec::new(),
        }
    }

    pub(crate) fn set_would_block_error(&mut self, error: fn() -> E) {
        self.would_block_error = error;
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
    /// assert_eq!(reply.try_wait()?, 440);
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
    /// - [`TryWaitError::Pending`]: there is no answer yet.
    /// - [`TryWaitError::Failed`]: the call failed, or [no answer will
    ///   come](Self#when-no-answer-will-come).
    pub fn try_wait(&mut self) -> Result<T, TryWaitError<E>> {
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
                Ok(None) => return Err(TryWaitError::Pending),
                Ok(Some(answer)) => answer,
                Err(_) => Err((self.no_answer_error)()),
            };
            *source = AnswerSource::AlreadyTaken;
            return answer.map_err(TryWaitError::Failed);
        }
        let waker = self.waker.clone().unwrap_or_else(|| Waker::noop().clone());
        match self.poll_answer(&mut Context::from_waker(&waker)) {
            Poll::Ready(answer) => answer.map_err(TryWaitError::Failed),
            Poll::Pending => Err(TryWaitError::Pending),
        }
    }

    fn block_until(&mut self, deadline: Option<Instant>) -> Option<Result<T, E>> {
        if never_blocks() && deadline.is_none_or(|deadline| deadline > Instant::now()) {
            // A look, which leaves a polling task its place.
            let waker = self.waker.clone().unwrap_or_else(|| Waker::noop().clone());
            return Some(match self.poll_answer(&mut Context::from_waker(&waker)) {
                Poll::Ready(answer) => answer,
                Poll::Pending => Err(match &self.thread_binding {
                    Some(thread_binding) => (thread_binding.would_block_error)(),
                    None => (self.would_block_error)(),
                }),
            });
        }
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
    /// - [`WaitTimeoutError::Timeout`]: there was no answer in time. You can wait again.
    /// - [`WaitTimeoutError::Failed`]: as for [`try_wait`](Self::try_wait).
    ///
    /// See [`Reply`]'s [examples](Reply#examples).
    pub fn wait_timeout(&mut self, timeout: Duration) -> Result<T, WaitTimeoutError<E>> {
        match self.block_until(Instant::now().checked_add(timeout)) {
            Some(answer) => answer.map_err(WaitTimeoutError::Failed),
            None => Err(WaitTimeoutError::Timeout),
        }
    }

    /// Waits for the answer until `deadline` at most.
    ///
    /// If `deadline` has passed already, this returns an answer that has arrived.
    ///
    /// # Errors
    ///
    /// The same as [`wait_timeout`](Self::wait_timeout).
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
    /// assert_eq!(first.wait_deadline(deadline)? + second.wait_deadline(deadline)?, 3);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn wait_deadline(&mut self, deadline: Instant) -> Result<T, WaitTimeoutError<E>> {
        match self.block_until(Some(deadline)) {
            Some(answer) => answer.map_err(WaitTimeoutError::Failed),
            None => Err(WaitTimeoutError::Timeout),
        }
    }

    /// Returns the error that [`wait`](Self::wait) fails with on this thread while there is no answer, or
    /// `None` where it may block: see [Replies of one thread](Self#replies-of-one-thread) and
    /// [Threads that never block](Self#threads-that-never-block).
    ///
    /// It does not look whether the answer is there: a reply that has one still returns the error
    /// here, and [`wait`](Self::wait) returns the answer. A reply of one thread asked on another
    /// is the exception: `wait` fails there with this error, answer or not.
    ///
    /// It is for code that waits for a reply by means of its own, and so has to refuse where
    /// [`wait`](Self::wait) would.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_types::{ErrorKind, Reply, hosting};
    ///
    /// let (_answer, reply) = hosting::channel::<u32, _>();
    /// assert!(reply.blocking_error().is_none());
    /// let _never = hosting::never_block();
    /// let error: tutti_plugin_types::Error = reply.blocking_error().expect("never blocks");
    /// assert_eq!(error.kind(), ErrorKind::WrongThread);
    /// # drop(_never);
    /// // A wait for a reply of one thread blocks on no thread, and on another than its own
    /// // it fails with the same error.
    /// let bound: Reply<u32> = hosting::on_this_thread(|_| std::task::Poll::Pending);
    /// std::thread::spawn(move || {
    ///     let error = bound.blocking_error().expect("not its thread");
    ///     assert_eq!(error.to_string(), bound.wait().unwrap_err().to_string());
    /// })
    /// .join()
    /// .expect("asked elsewhere");
    /// ```
    #[must_use]
    pub fn blocking_error(&self) -> Option<E> {
        match &self.thread_binding {
            // `wait` never blocks for one of these, on its thread or on another.
            Some(binding) if binding.thread == thread::current().id() => {
                Some((binding.would_block_error)())
            }
            Some(binding) => Some((binding.wrong_thread_error)()),
            None => never_blocks().then(|| (self.would_block_error)()),
        }
    }

    /// Waits for the answer, however long it takes.
    ///
    /// On Windows, do not call this on the thread that runs your windows for a reply of a plugin
    /// in another process: see [Replies of one thread](Self#replies-of-one-thread).
    ///
    /// # Errors
    ///
    /// The call failed, [no answer will come](Self#when-no-answer-will-come), or waiting would
    /// keep the answer from coming: see [Replies of one thread](Self#replies-of-one-thread) and
    /// [Threads that never block](Self#threads-that-never-block).
    pub fn wait(mut self) -> Result<T, E> {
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

/// Why [`Reply::try_wait`] gave no value.
#[derive(Debug)]
pub enum TryWaitError<E = Error> {
    /// No answer yet.
    Pending,
    /// The call failed.
    Failed(E),
}

impl<E: fmt::Display> fmt::Display for TryWaitError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TryWaitError::Pending => f.write_str("reply: no answer yet"),
            TryWaitError::Failed(error) => error.fmt(f),
        }
    }
}

impl<E: error::Error> error::Error for TryWaitError<E> {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            TryWaitError::Pending => None,
            TryWaitError::Failed(error) => error.source(),
        }
    }
}

/// Why [`Reply::wait_timeout`] and [`Reply::wait_deadline`] gave no value.
#[derive(Debug)]
pub enum WaitTimeoutError<E = Error> {
    /// No answer in time. The call still runs, and the reply can be waited on again.
    Timeout,
    /// The call failed.
    Failed(E),
}

impl<E: fmt::Display> fmt::Display for WaitTimeoutError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WaitTimeoutError::Timeout => f.write_str("reply: no answer in time"),
            WaitTimeoutError::Failed(error) => error.fmt(f),
        }
    }
}

impl<E: error::Error> error::Error for WaitTimeoutError<E> {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            WaitTimeoutError::Timeout => None,
            WaitTimeoutError::Failed(error) => error.source(),
        }
    }
}

/// The call's own error, or [`ErrorKind::TimedOut`] for a wait that ran out, so that `?` works
/// where an [`Error`] is returned.
impl From<WaitTimeoutError> for Error {
    fn from(error: WaitTimeoutError) -> Error {
        match error {
            WaitTimeoutError::Timeout => timed_out(),
            WaitTimeoutError::Failed(error) => error,
        }
    }
}

/// Drops the value the call gave back, as `From<Failed<T>>` does.
impl<T> From<WaitTimeoutError<Failed<T>>> for Error {
    fn from(error: WaitTimeoutError<Failed<T>>) -> Error {
        match error {
            WaitTimeoutError::Timeout => timed_out(),
            WaitTimeoutError::Failed(failed) => failed.into(),
        }
    }
}

fn timed_out() -> Error {
    Error::new(ErrorKind::TimedOut, "reply: no answer in time")
}
