use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use tutti_plugin_host::web_time::Instant;

use super::*;

/// Only a hang runs this out.
const LIMIT: Duration = Duration::from_secs(60);

/// Runs `body` with a main loop of a thread of its own, and fails when it does not return.
fn on_a_loop(body: impl FnOnce(&mut MainLoop, Waker) + Send + 'static) {
    let (done, is_done) = mpsc::channel();
    let thread = thread::spawn(move || {
        let (mut main_loop, waker) = MainLoop::new().expect("a main loop");
        body(&mut main_loop, waker);
        let _ = done.send(());
    });
    match is_done.recv_timeout(LIMIT) {
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("the wait did not return"),
        _ => thread.join().expect("the body"),
    }
}

/// A server with nothing to do, for waits with no windows.
pub(super) struct Unserved;

impl Served for Unserved {
    fn turn(&mut self) {}

    fn event(&mut self, _: WindowId, _: Event) -> bool {
        false
    }

    fn sizing(&mut self, _: WindowId, size: EditorSize) -> EditorSize {
        size
    }
}

fn wait(main_loop: &mut MainLoop, until: Option<Instant>) {
    let _ = main_loop.wait::<()>(until, &[], &mut Unserved);
}

/// A wake before the wait ends it, and so does one after an earlier wake was taken.
#[test]
fn a_wake_before_a_wait_is_not_lost() {
    on_a_loop(|main_loop, waker| {
        for _ in 0..3 {
            let waker = waker.clone();
            thread::spawn(move || {
                waker.wake();
                waker.wake();
            })
            .join()
            .expect("the waking thread");
            wait(main_loop, None);
        }
    });
}

#[test]
fn a_wake_ends_a_wait_in_progress() {
    on_a_loop(|main_loop, waker| {
        let (woke, is_woken) = mpsc::channel();
        let waking = thread::spawn(move || {
            // Wakes until the waiter says it has returned from two waits, however the two threads are scheduled.
            while is_woken.try_recv().is_err() {
                waker.wake();
                thread::yield_now();
            }
        });
        wait(main_loop, None);
        wait(main_loop, None);
        woke.send(()).expect("the waking thread");
        waking.join().expect("the waking thread");
    });
}

/// With nothing to wake it, a wait lasts until its instant: it may return before, but not again and again.
#[test]
fn a_wait_ends_at_its_instant() {
    on_a_loop(|main_loop, _waker| {
        let until = Instant::now() + Duration::from_millis(50);
        let mut returns = 0;
        while Instant::now() < until {
            wait(main_loop, Some(until));
            returns += 1;
            // Far more than a wait cut short now and then, far fewer than one that does not wait.
            assert!(returns < 100, "a wait returns at once");
        }
    });
}
