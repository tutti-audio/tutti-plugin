//! Replies whose answer is made on the plugin's main thread.
//!
//! A [`Reply`] may cross threads when its value may, so it cannot hold what stays on the main
//! thread. That is kept in a table of the thread, and the reply holds its number. A reply dropped on
//! another thread leaves the number for the main thread, which drops what it names at its next
//! [`drop_abandoned_entries`].

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::thread::{self, ThreadId};

use tutti_plugin_types::{Error, ErrorKind, Reply, hosting};

thread_local! {
    static PENDING_POLLS: RefCell<HashMap<u64, Box<dyn Any>>> = RefCell::new(HashMap::new());
    static NEXT_ENTRY_NUMBER: Cell<u64> = const { Cell::new(0) };
    /// The entries whose replies were dropped on other threads.
    static DROPPED_ENTRIES: Arc<Mutex<Vec<u64>>> = Arc::default();
}

type PollFn<T> = Box<dyn FnMut(&mut Context<'_>) -> Poll<Result<T, Error>>>;

/// The number of an entry of the table, which goes with the reply that holds it.
struct PollEntry {
    number: u64,
    owner_thread: ThreadId,
    dropped: Arc<Mutex<Vec<u64>>>,
}

impl Drop for PollEntry {
    fn drop(&mut self) {
        match thread::current().id() == self.owner_thread {
            true => remove_entry(self.number),
            false => self
                .dropped
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(self.number),
        }
    }
}

/// Drops the entry `number` of this thread's table. Out of the borrow: what it holds may drop
/// entries of its own.
fn remove_entry(number: u64) {
    let removed = PENDING_POLLS
        .try_with(|waiting| waiting.try_borrow_mut().ok()?.remove(&number))
        .ok()
        .flatten();
    drop(removed);
}

/// Drops what the replies of this thread that were dropped on other threads left behind. Every
/// call into the library that a main thread makes again and again does this.
pub(crate) fn drop_abandoned_entries() {
    let Ok(dropped) = DROPPED_ENTRIES.try_with(|dropped| {
        std::mem::take(&mut *dropped.lock().unwrap_or_else(PoisonError::into_inner))
    }) else {
        return;
    };
    dropped.into_iter().for_each(remove_entry);
}

/// A reply that asks `poll` for its answer on the thread that calls this.
pub(crate) fn on_main_thread<T: 'static>(
    poll: impl FnMut(&mut Context<'_>) -> Poll<Result<T, Error>> + 'static,
) -> Reply<T> {
    drop_abandoned_entries();
    let number = NEXT_ENTRY_NUMBER.replace(NEXT_ENTRY_NUMBER.get() + 1);
    let poll: PollFn<T> = Box::new(poll);
    PENDING_POLLS.with_borrow_mut(|waiting| waiting.insert(number, Box::new(poll)));
    let entry = PollEntry {
        number,
        owner_thread: thread::current().id(),
        dropped: DROPPED_ENTRIES.with(Arc::clone),
    };
    hosting::on_this_thread(move |cx| {
        // The whole of it, so that it is dropped with the reply and not before.
        let entry = &entry;
        drop_abandoned_entries();
        let gone = || Error::new(ErrorKind::Gone, "reply: no answer will come");
        // Taken out while it runs: it may call into the plugin, which may make another reply.
        let Some(mut poll) = PENDING_POLLS.with_borrow_mut(|waiting| waiting.remove(&entry.number))
        else {
            return Poll::Ready(Err(gone()));
        };
        let polled = match poll.downcast_mut::<PollFn<T>>() {
            Some(poll) => poll(cx),
            None => Poll::Ready(Err(gone())),
        };
        if polled.is_pending() {
            PENDING_POLLS.with_borrow_mut(|waiting| waiting.insert(entry.number, poll));
        }
        polled
    })
}

/// Returns a reply that answers with what `change` makes of the answer of `reply`, on the thread
/// that calls this.
///
/// Called off the main thread on a reply bound to it, `change` is handed an error of kind
/// [`WrongThread`](crate::ErrorKind::WrongThread) as the answer.
///
/// Use it to go on after a reply of a plugin in your own process, such as that of
/// [`Plugin::load`](crate::Plugin::load): what is done with the plugin stays on its main thread.
/// Like the replies of [`hosting::on_this_thread`], the new one is answered on this thread only,
/// and [`wait`](Reply::wait) does not block for it.
///
/// `change` runs when the new reply is first looked at after `reply` has its answer, and `reply`
/// is not looked at before. Dropped before that, the new reply drops `reply` and `change`: on this
/// thread at once, and else at a later call of this library on this thread.
///
/// # Examples
///
/// ```
/// use tutti_plugin_host::{Reply, then_on_this_thread};
///
/// let mut reply = then_on_this_thread(Reply::ready(Ok(440)), |answer| answer.map(|n| n * 2));
/// assert_eq!(reply.try_wait()?, 880);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`hosting::on_this_thread`]: tutti_plugin_types::hosting::on_this_thread
pub fn then_on_this_thread<T: 'static, U: 'static>(
    mut reply: Reply<T>,
    change: impl FnOnce(Result<T, Error>) -> Result<U, Error> + 'static,
) -> Reply<U> {
    let mut change = Some(change);
    on_main_thread(move |cx| {
        Pin::new(&mut reply)
            .poll(cx)
            .map(|answer| match change.take() {
                Some(change) => change(answer),
                None => Err(Error::new(ErrorKind::Gone, "reply: no answer will come")),
            })
    })
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use tutti_plugin_types::TryWaitError;

    use super::*;

    fn failed<T>(reply: &mut Reply<T>) -> ErrorKind {
        match reply.try_wait() {
            Err(TryWaitError::Failed(error)) => error.kind(),
            Err(TryWaitError::Pending) => panic!("no answer"),
            Ok(_) => panic!("an answer"),
        }
    }

    fn arrives(source: &Rc<Cell<Option<i32>>>) -> Reply<i32> {
        let source = Rc::clone(source);
        on_main_thread(move |_| match source.take() {
            Some(value) => Poll::Ready(Ok(value)),
            None => Poll::Pending,
        })
    }

    #[test]
    fn a_reply_answers_once_when_its_answer_arrives() {
        let source = Rc::new(Cell::new(None));
        let mut reply = arrives(&source);
        assert!(matches!(reply.try_wait(), Err(TryWaitError::Pending)));
        source.set(Some(7));
        assert_eq!(reply.try_wait().unwrap(), 7);
        source.set(Some(8));
        assert_eq!(failed(&mut reply), ErrorKind::Gone);
        assert_eq!(Rc::strong_count(&source), 1, "nothing is left behind");
    }

    #[test]
    fn a_change_is_made_when_the_answer_arrives() {
        let source = Rc::new(Cell::new(None));
        let mut changed = then_on_this_thread(arrives(&source), |answer| answer.map(|n| n + 1));
        assert!(matches!(changed.try_wait(), Err(TryWaitError::Pending)));
        source.set(Some(7));
        assert_eq!(changed.try_wait().unwrap(), 8);
    }

    /// An open of an editor, as the Audio Unit's: its view may be there from the start, and it goes
    /// into the window when the app looks, unless the app has closed the editor by then.
    #[test]
    fn a_changed_reply_looks_at_its_answer_only_when_looked_at() {
        let (is_closed, is_attached) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
        let open = on_main_thread({
            let (is_closed, is_attached) = (Rc::clone(&is_closed), Rc::clone(&is_attached));
            move |_| {
                Poll::Ready(match is_closed.get() {
                    true => Err(Error::new(ErrorKind::Gone, "closed on its way")),
                    false => {
                        is_attached.set(true);
                        Ok(1)
                    }
                })
            }
        });
        let mut changed = then_on_this_thread(open, |answer| answer);
        assert!(!is_attached.get(), "nobody has looked");
        is_closed.set(true);
        assert_eq!(failed(&mut changed), ErrorKind::Gone);
        assert!(!is_attached.get());
    }

    #[test]
    fn a_reply_that_is_dropped_leaves_nothing() {
        let source = Rc::new(Cell::new(None));
        drop(arrives(&source));
        assert_eq!(Rc::strong_count(&source), 1);
    }

    #[test]
    fn another_thread_is_told_it_is_the_wrong_one() {
        let source = Rc::new(Cell::new(None));
        let mut reply = arrives(&source);
        let (kind, mut reply) = std::thread::spawn(move || (failed(&mut reply), reply))
            .join()
            .unwrap();
        assert_eq!(kind, ErrorKind::WrongThread);
        // It is as it was, here.
        source.set(Some(7));
        assert_eq!(reply.try_wait().unwrap(), 7);
    }

    #[test]
    fn a_change_is_given_the_failure() {
        let failed_reply = Reply::<i32>::ready(Err(Error::new(ErrorKind::Refused, "refused")));
        let mut reply = then_on_this_thread(failed_reply, |answer| {
            answer.map_err(|_| Error::new(ErrorKind::Io, "changed"))
        });
        assert_eq!(failed(&mut reply), ErrorKind::Io);
    }

    #[test]
    fn a_reply_dropped_on_another_thread_is_cleaned_up_here() {
        let source = Rc::new(Cell::new(None));
        let reply = arrives(&source);
        std::thread::spawn(move || drop(reply)).join().unwrap();
        assert_eq!(Rc::strong_count(&source), 2, "not from that thread");
        drop_abandoned_entries();
        assert_eq!(Rc::strong_count(&source), 1);
    }

    #[test]
    fn blocking_for_an_answer_of_this_threads_run_loop_fails_at_once() {
        let source = Rc::new(Cell::new(None));
        let kind = arrives(&source).wait().unwrap_err().kind();
        assert_eq!(kind, ErrorKind::WrongThread);
    }
}
