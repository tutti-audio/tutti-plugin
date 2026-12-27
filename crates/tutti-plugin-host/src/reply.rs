//! Replies whose answer is made on the plugin's main thread.
//!
//! A [`Reply`] may cross threads when its value may, so it cannot hold what stays on the main
//! thread. That is kept in a table of the thread, and the reply holds its number.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use tutti_plugin_types::{Error, ErrorKind, Reply};

thread_local! {
    static WAITING: RefCell<HashMap<u64, Box<dyn Any>>> = RefCell::new(HashMap::new());
    static NEXT: Cell<u64> = const { Cell::new(0) };
}

type Poller<T> = Box<dyn FnMut(&mut Context<'_>) -> Poll<Result<T, Error>>>;

/// The number of an entry of the table, which goes with the reply that holds it.
struct Entry(u64);

impl Drop for Entry {
    fn drop(&mut self) {
        // Dropped on another thread, or as the thread ends, the entry is left to the thread.
        let removed = WAITING
            .try_with(|waiting| waiting.try_borrow_mut().ok()?.remove(&self.0))
            .ok()
            .flatten();
        drop(removed);
    }
}

/// A reply that asks `poll` for its answer on the thread that calls this.
pub(crate) fn on_main_thread<T: 'static>(
    poll: impl FnMut(&mut Context<'_>) -> Poll<Result<T, Error>> + 'static,
) -> Reply<T> {
    let number = NEXT.replace(NEXT.get() + 1);
    let poll: Poller<T> = Box::new(poll);
    WAITING.with_borrow_mut(|waiting| waiting.insert(number, Box::new(poll)));
    let entry = Entry(number);
    Reply::from_poll(move |cx| {
        // The whole of it, so that it is dropped with the reply and not before.
        let entry = &entry;
        // Taken out while it runs: it may call into the plugin, which may make another reply.
        let Some(mut poll) = WAITING.with_borrow_mut(|waiting| waiting.remove(&entry.0)) else {
            return Poll::Ready(Err(Error::new(
                ErrorKind::WrongThread,
                "reply: it is answered on the plugin's main thread only",
            )));
        };
        let polled = match poll.downcast_mut::<Poller<T>>() {
            Some(poll) => poll(cx),
            None => Poll::Ready(Err(Error::new(
                ErrorKind::Gone,
                "reply: no answer will come",
            ))),
        };
        if polled.is_pending() {
            WAITING.with_borrow_mut(|waiting| waiting.insert(entry.0, poll));
        }
        polled
    })
}

/// `reply` with its answer changed by `change`, on the thread that calls this.
pub(crate) fn then<T: 'static, U: 'static>(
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

    use tutti_plugin_types::TryRecvError;

    use super::*;

    fn failed<T>(reply: &Reply<T>) -> ErrorKind {
        match reply.try_recv() {
            Err(TryRecvError::Failed(error)) => error.kind(),
            Err(TryRecvError::Empty) => panic!("no answer"),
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
        let reply = arrives(&source);
        assert!(matches!(reply.try_recv(), Err(TryRecvError::Empty)));
        source.set(Some(7));
        assert_eq!(reply.try_recv().unwrap(), 7);
        source.set(Some(8));
        assert_eq!(failed(&reply), ErrorKind::Gone);
        assert_eq!(Rc::strong_count(&source), 1, "nothing is left behind");
    }

    #[test]
    fn a_change_is_made_when_the_answer_arrives() {
        let source = Rc::new(Cell::new(None));
        let changed = then(arrives(&source), |answer| answer.map(|n| n + 1));
        assert!(matches!(changed.try_recv(), Err(TryRecvError::Empty)));
        source.set(Some(7));
        assert_eq!(changed.try_recv().unwrap(), 8);
    }

    #[test]
    fn a_reply_that_is_dropped_leaves_nothing() {
        let source = Rc::new(Cell::new(None));
        drop(arrives(&source));
        assert_eq!(Rc::strong_count(&source), 1);
    }

    #[test]
    fn another_thread_is_told_it_is_the_wrong_one() {
        let reply = on_main_thread::<i32>(|_| Poll::Pending);
        let kind = std::thread::spawn(move || failed(&reply)).join().unwrap();
        assert_eq!(kind, ErrorKind::WrongThread);
    }

    #[test]
    fn a_change_is_given_the_failure() {
        let failed_reply = Reply::<i32>::ready(Err(Error::new(ErrorKind::Refused, "refused")));
        let reply = then(failed_reply, |answer| {
            answer.map_err(|_| Error::new(ErrorKind::Io, "changed"))
        });
        assert_eq!(failed(&reply), ErrorKind::Io);
    }
}
