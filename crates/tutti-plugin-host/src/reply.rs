use std::cell::Cell;
use std::fmt;
use std::marker::PhantomData;

use tutti_plugin_types::{Error, ErrorKind, TryRecvError};

/// The answer to a call that some plugins cannot answer at once.
///
/// A CLAP or a VST 3 plugin has answered when the call returns, so the first
/// [`try_recv`](Self::try_recv) gives the answer. Other formats load a plugin while your event loop
/// runs: write your app as if any plugin may take its time, by keeping the reply and checking it
/// again.
///
/// There is no call that waits. The plugin may need the main thread to finish, and that is the
/// thread that would wait.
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
    answer: Cell<Answer<T>>,
    /// An answer is made and taken on the main thread.
    _main_thread: PhantomData<*const ()>,
}

/// Gives the answer once it has arrived. It is not called again after that.
type Poll<T> = Box<dyn FnMut() -> Option<Result<T, Error>>>;

enum Answer<T> {
    Ready(Result<T, Error>),
    Pending(Poll<T>),
    Taken,
}

impl<T> Reply<T> {
    fn new(answer: Answer<T>) -> Reply<T> {
        Reply {
            answer: Cell::new(answer),
            _main_thread: PhantomData,
        }
    }

    /// A reply that has its answer already.
    pub(crate) fn answered(answer: Result<T, Error>) -> Reply<T> {
        Reply::new(Answer::Ready(answer))
    }

    /// A reply whose answer `poll` gives when it arrives.
    pub(crate) fn pending(poll: impl FnMut() -> Option<Result<T, Error>> + 'static) -> Reply<T> {
        Reply::new(Answer::Pending(Box::new(poll)))
    }

    /// Returns the answer if it has arrived.
    ///
    /// # Errors
    ///
    /// - [`TryRecvError::Empty`]: there is no answer yet.
    /// - [`TryRecvError::Failed`]: the call failed. The error is [`ErrorKind::Gone`] if you already
    ///   took the answer.
    pub fn try_recv(&self) -> Result<T, TryRecvError> {
        let answer = match self.answer.replace(Answer::Taken) {
            Answer::Ready(answer) => answer,
            Answer::Pending(mut poll) => {
                let Some(answer) = poll() else {
                    self.answer.set(Answer::Pending(poll));
                    return Err(TryRecvError::Empty);
                };
                answer
            }
            Answer::Taken => Err(Error::new(
                ErrorKind::Gone,
                "reply: the answer was taken already",
            )),
        };
        answer.map_err(TryRecvError::Failed)
    }
}

impl<T: 'static> Reply<T> {
    /// A reply with what `change` makes of this one's answer.
    pub(crate) fn then<U>(
        self,
        change: impl FnOnce(Result<T, Error>) -> Result<U, Error> + 'static,
    ) -> Reply<U> {
        match self.answer.into_inner() {
            Answer::Ready(answer) => Reply::answered(change(answer)),
            Answer::Pending(mut poll) => {
                let mut change = Some(change);
                Reply::pending(move || {
                    let answer = poll()?;
                    Some(change.take()?(answer))
                })
            }
            Answer::Taken => Reply::new(Answer::Taken),
        }
    }
}

impl<T> fmt::Debug for Reply<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reply").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    fn error(kind: ErrorKind) -> Error {
        Error::new(kind, "test")
    }

    fn failed<T>(reply: &Reply<T>) -> ErrorKind {
        match reply.try_recv() {
            Err(TryRecvError::Failed(error)) => error.kind(),
            Err(TryRecvError::Empty) => panic!("no answer"),
            Ok(_) => panic!("an answer"),
        }
    }

    #[test]
    fn a_pending_reply_answers_once_when_its_answer_arrives() {
        let arrived = Rc::new(Cell::new(None));
        let source = Rc::clone(&arrived);
        let reply = Reply::pending(move || source.take().map(Ok));
        assert!(matches!(reply.try_recv(), Err(TryRecvError::Empty)));
        arrived.set(Some(7));
        assert_eq!(reply.try_recv().unwrap(), 7);
        arrived.set(Some(8));
        assert_eq!(failed(&reply), ErrorKind::Gone);
    }

    #[test]
    fn a_change_is_made_when_the_answer_arrives() {
        let arrived = Rc::new(Cell::new(None));
        let source = Rc::clone(&arrived);
        let changed = Rc::new(Cell::new(false));
        let mark = Rc::clone(&changed);
        let reply = Reply::pending(move || source.take()).then(move |answer: Result<i32, _>| {
            mark.set(true);
            answer.map(|n| n + 1)
        });
        assert!(matches!(reply.try_recv(), Err(TryRecvError::Empty)));
        assert!(!changed.get());
        arrived.set(Some(Ok(7)));
        assert_eq!(reply.try_recv().unwrap(), 8);
        assert_eq!(failed(&reply), ErrorKind::Gone);
    }

    #[test]
    fn a_change_is_given_the_failure() {
        let reply = Reply::<i32>::answered(Err(error(ErrorKind::Refused)))
            .then(|answer| answer.map_err(|_| error(ErrorKind::Io)));
        assert_eq!(failed(&reply), ErrorKind::Io);
    }
}
