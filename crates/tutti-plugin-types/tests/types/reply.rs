//! What a `Reply` guarantees, whatever it is answered on.

use std::future::Future;
use std::pin::Pin;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::thread;
use std::time::{Duration, Instant};

use tutti_plugin_types::hosting::{self, ReplySender};
use tutti_plugin_types::{Error, ErrorKind, Reply, TryWaitError, WaitTimeoutError};

/// A bound that only guards a hang.
const HANG_GUARD: Duration = Duration::from_secs(30);

fn gone(reply: &mut Reply<u32>) -> bool {
    matches!(reply.try_wait(), Err(TryWaitError::Failed(error)) if error.kind() == ErrorKind::Gone)
}

/// Says each time it is woken.
struct SendsOnWake(mpsc::Sender<&'static str>, &'static str);

impl Wake for SendsOnWake {
    fn wake(self: Arc<Self>) {
        let _ = self.0.send(self.1);
    }
}

fn waker_that_sends(name: &'static str) -> (Waker, mpsc::Receiver<&'static str>) {
    let (sender, woken) = mpsc::channel();
    (Waker::from(Arc::new(SendsOnWake(sender, name))), woken)
}

fn poll(reply: &mut Reply<u32>, waker: &Waker) -> Poll<Option<u32>> {
    Pin::new(reply)
        .poll(&mut Context::from_waker(waker))
        .map(Result::ok)
}

#[test]
fn a_dropped_replier_answers_gone() {
    let (reply_sender, mut reply) = hosting::channel::<u32, Error>();
    drop(reply_sender);
    assert!(gone(&mut reply));
}

#[test]
fn an_answer_is_given_once() {
    let (reply_sender, mut reply) = hosting::channel::<u32, Error>();
    reply_sender.send(Ok(1));
    assert_eq!(poll(&mut reply, Waker::noop()), Poll::Ready(Some(1)));
    assert!(gone(&mut reply));
    assert_eq!(poll(&mut reply, Waker::noop()), Poll::Ready(None));
}

#[test]
fn only_the_last_waker_is_woken_and_a_dropped_replier_wakes_it() {
    for answer in [true, false] {
        let (sender, woken) = mpsc::channel();
        let first = Waker::from(Arc::new(SendsOnWake(sender.clone(), "first")));
        let second = Waker::from(Arc::new(SendsOnWake(sender, "second")));
        let (reply_sender, mut reply) = hosting::channel::<u32, Error>();
        assert!(poll(&mut reply, &first).is_pending());
        assert!(poll(&mut reply, &second).is_pending());
        match answer {
            true => reply_sender.send(Ok(1)),
            false => drop(reply_sender),
        }
        assert_eq!(woken.try_iter().collect::<Vec<_>>(), ["second"]);
    }
}

/// A look, and a wait that timed out, leave the task that polled to be woken.
#[test]
fn a_look_between_two_polls_leaves_the_task_to_be_woken() {
    let (waker, woken) = waker_that_sends("task");
    let (reply_sender, mut reply) = hosting::channel::<u32, Error>();
    assert!(poll(&mut reply, &waker).is_pending());
    assert_eq!(reply.try_wait().ok(), None);
    reply_sender.send(Ok(1));
    assert_eq!(woken.try_iter().collect::<Vec<_>>(), ["task"]);

    let (reply_sender, mut reply) = hosting::channel::<u32, Error>();
    assert!(poll(&mut reply, &waker).is_pending());
    assert!(matches!(
        reply.wait_timeout(Duration::from_millis(1)),
        Err(WaitTimeoutError::Timeout)
    ));
    // The wait took the task's place for a while, so the task is woken to poll again.
    assert_eq!(woken.try_iter().collect::<Vec<_>>(), ["task"]);
    assert!(poll(&mut reply, &waker).is_pending());
    reply_sender.send(Ok(1));
    assert_eq!(woken.try_iter().collect::<Vec<_>>(), ["task"]);
}

/// The same of a reply that asks a function.
#[test]
fn a_look_asks_with_the_waker_of_the_task() {
    let (waker, woken) = waker_that_sends("task");
    let kept: Arc<Mutex<Option<Waker>>> = Arc::default();
    let mut reply: Reply<u32> = hosting::from_poll({
        let kept = Arc::clone(&kept);
        move |cx| {
            *kept.lock().expect("unpoisoned") = Some(cx.waker().clone());
            Poll::Pending
        }
    });
    assert!(poll(&mut reply, &waker).is_pending());
    assert_eq!(reply.try_wait().ok(), None);
    kept.lock()
        .expect("unpoisoned")
        .take()
        .expect("kept")
        .wake();
    assert_eq!(woken.try_iter().collect::<Vec<_>>(), ["task"]);
}

#[test]
fn a_wait_returns_what_another_thread_sends() {
    let (reply_sender, reply) = hosting::channel::<u32, Error>();
    let (sender, answer) = mpsc::channel();
    let waits = thread::spawn(move || sender.send(reply.wait().ok()));
    reply_sender.send(Ok(1));
    assert_eq!(answer.recv_timeout(HANG_GUARD), Ok(Some(1)));
    waits.join().expect("no panic").expect("received");
}

/// A waker may answer another reply and look at it, on the thread that sends: nothing is locked
/// then.
#[test]
fn a_waker_that_sends_and_looks_in_its_wake_does_not_hang() {
    struct Answers(
        Mutex<Option<(ReplySender<u32>, Reply<u32>)>>,
        mpsc::Sender<Option<u32>>,
    );
    impl Wake for Answers {
        fn wake(self: Arc<Self>) {
            if let Some((reply_sender, mut reply)) = self.0.lock().expect("unpoisoned").take() {
                reply_sender.send(Ok(2));
                let _ = self.1.send(reply.try_wait().ok());
            }
        }
    }
    let (first, mut waited) = hosting::channel::<u32, Error>();
    let (sender, found) = mpsc::channel();
    let waker = Waker::from(Arc::new(Answers(
        Mutex::new(Some(hosting::channel::<u32, Error>())),
        sender,
    )));
    assert!(poll(&mut waited, &waker).is_pending());
    first.send(Ok(1));
    assert_eq!(found.recv_timeout(HANG_GUARD), Ok(Some(2)));
}

#[test]
fn every_owner_given_to_a_reply_is_kept() {
    let (first, second) = (Arc::new(()), Arc::new(()));
    let reply: Reply<u32> = hosting::with_owner(Reply::ready(Ok(1)), first.clone());
    let reply = hosting::with_owner(reply, second.clone());
    assert_eq!(
        (Arc::strong_count(&first), Arc::strong_count(&second)),
        (2, 2)
    );
    drop(reply);
    assert_eq!(
        (Arc::strong_count(&first), Arc::strong_count(&second)),
        (1, 1)
    );
}

/// A reply of one thread is not spent by being looked at from another, and nobody blocks for it.
#[test]
fn a_reply_of_one_thread_stays_as_it_was_on_another() {
    let mut looked = 0;
    let mut reply: Reply<u32> = hosting::on_this_thread(move |_| {
        looked += 1;
        match looked {
            1 => Poll::Pending,
            _ => Poll::Ready(Ok(7)),
        }
    });
    let kind = |error: TryWaitError<Error>| match error {
        TryWaitError::Failed(error) => error.kind(),
        TryWaitError::Pending => panic!("an error"),
    };
    let mut reply = thread::spawn(move || {
        assert_eq!(
            kind(reply.try_wait().expect_err("there")),
            ErrorKind::WrongThread
        );
        reply
    })
    .join()
    .expect("no panic");
    assert!(matches!(reply.try_wait(), Err(TryWaitError::Pending)));
    assert_eq!(reply.try_wait().expect("here"), 7);
    let pending: Reply<u32> = hosting::on_this_thread(|_| Poll::Pending);
    assert_eq!(
        pending.wait().expect_err("at once").kind(),
        ErrorKind::WrongThread
    );
}

/// On a thread that never blocks, no wait does: of a reply that is sent, of one that is polled, of
/// one made of another, and of one of this thread.
#[test]
fn no_wait_blocks_a_thread_that_never_blocks() {
    let (reply_sender, mut sent): (_, Reply<u32>) = hosting::channel();
    let mut inner: Reply<u32> = hosting::from_poll(|_| Poll::Pending);
    let composed: Reply<u32> = hosting::from_poll(move |cx| Pin::new(&mut inner).poll(cx));
    let bound: Reply<u32> = hosting::on_this_thread(|_| Poll::Pending);
    let never = hosting::never_block();
    let refused = |reply: &mut Reply<u32>| {
        let started = Instant::now();
        for answer in [
            reply.wait_timeout(HANG_GUARD),
            reply.wait_deadline(Instant::now() + HANG_GUARD),
        ] {
            let Err(WaitTimeoutError::Failed(error)) = answer else {
                panic!("it waited: {answer:?}");
            };
            assert_eq!(error.kind(), ErrorKind::WrongThread);
        }
        assert!(started.elapsed() < HANG_GUARD / 2);
        // A wait that takes no time is as it is anywhere.
        assert!(matches!(
            reply.wait_timeout(Duration::ZERO),
            Err(WaitTimeoutError::Timeout)
        ));
    };
    refused(&mut sent);
    for mut reply in [composed, bound] {
        refused(&mut reply);
        assert_eq!(
            reply.wait().expect_err("at once").kind(),
            ErrorKind::WrongThread
        );
    }
    // The reply a timed wait was refused is as it was.
    reply_sender.send(Ok(7));
    assert_eq!(sent.wait_timeout(HANG_GUARD).expect("there"), 7);
    // Another thread blocks as before.
    thread::spawn(|| {
        let (reply_sender, reply): (_, Reply<u32>) = hosting::channel();
        let sending = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            reply_sender.send(Ok(8));
        });
        assert_eq!(reply.wait().expect("sent"), 8);
        sending.join().expect("sends");
    })
    .join()
    .expect("no panic");
    drop(never);
    let (reply_sender, reply): (_, Reply<u32>) = hosting::channel();
    let sending = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        reply_sender.send(Ok(9));
    });
    assert_eq!(reply.wait().expect("may block again"), 9);
    sending.join().expect("sends");
}

/// The sending end may be held across a `catch_unwind`, and both ends cross threads.
#[test]
fn the_ends_keep_their_auto_traits() {
    fn crosses<T: Send + Sync + Unpin>() {}
    fn unwinds<T: std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    crosses::<ReplySender<u32>>();
    crosses::<Reply<u32>>();
    unwinds::<ReplySender<u32>>();
}
