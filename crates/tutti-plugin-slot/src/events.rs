//! How the app gets what a slot says, and waits for it.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker, ready};

use tutti_buffers::Float;
use tutti_plugin_types::{Error, ErrorKind, TryWaitError};

use crate::calls::{Call, SlotEvent};
use crate::{Instance, PluginSlot};

struct Unpark(std::thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

impl<P: Instance, F: Float> PluginSlot<P, F> {
    /// The next thing the slot says, or `None` if there is nothing now. It never waits.
    pub fn try_next_event(&mut self) -> Option<SlotEvent> {
        self.go_on();
        self.events.pop_front()
    }

    /// The next thing the slot says, waking `cx` when there is more to take.
    ///
    /// It is woken by what a plugin in a server sends, by the slot's blocks, and by a plugin in
    /// this process through the `Host` that `in_process` returns.
    pub fn poll_next_event(&mut self, cx: &mut Context<'_>) -> Poll<SlotEvent> {
        self.waker.clone_from(cx.waker());
        loop {
            self.advance(cx);
            if let Some(event) = self.events.pop_front() {
                return Poll::Ready(event);
            }
            // Keeps the waker, then looks at the flag again: news from before is not missed.
            ready!(pin!(self.listener.notified()).poll(cx));
        }
    }

    /// The answer of `call`, if it has one. It never waits.
    ///
    /// # Errors
    ///
    /// [`Pending`](TryWaitError::Pending) while the call runs: try again.
    /// [`Failed`](TryWaitError::Failed) with the call's own error.
    ///
    /// # Panics
    ///
    /// For a call of another slot, and for one whose answer was taken.
    #[track_caller]
    pub fn try_wait<T, E>(&mut self, call: &mut Call<T, E>) -> Result<T, TryWaitError<E>> {
        self.check_call("try_wait", call);
        self.go_on();
        match self.take_answer(call) {
            Some(answer) => answer.map_err(TryWaitError::Failed),
            None => Err(TryWaitError::Pending),
        }
    }

    /// Takes the plugin forward until `call` is answered. Other events wait to be taken.
    ///
    /// A move that ends needs the plugin back from the audio thread, so it waits for the block
    /// that runs, if one does.
    ///
    /// # Errors
    ///
    /// The call's own.
    ///
    /// For a [`load`](Self::load) whose plugin has not come, on a thread that must not block for
    /// it, [`WrongThread`](ErrorKind::WrongThread), as
    /// [`Reply::wait`](tutti_plugin_types::Reply::wait) fails there: a load of an
    /// Audio Unit in this process may come only while the main thread's run loop turns. The call
    /// is given up with it, which stops the load. Take the slot's events there, or look with
    /// [`try_wait`](Self::try_wait). A plugin that is there at once, as a unit may be, is waited
    /// for with success.
    ///
    /// # Panics
    ///
    /// For a call of another slot, for one whose answer was taken, and on a thread that has a
    /// [`SlotBlock`](crate::SlotBlock) of this slot, which would wait for itself.
    #[track_caller]
    pub fn wait<T, E>(&mut self, mut call: Call<T, E>) -> Result<T, E> {
        self.check_call("wait", &call);
        assert!(
            !self.slot.flags.has_block_here(),
            "wait: this thread has a block of the slot"
        );
        if let Some(answer) = self.take_answer(&mut call) {
            return answer;
        }
        self.wait_until(|slot| {
            slot.take_answer(&mut call).or_else(|| {
                let (id, error) = slot.blocked_load()?;
                (id == call.id).then(|| {
                    slot.stop_loading();
                    (call.take)(Err(error))
                })
            })
        })
    }

    #[track_caller]
    fn check_call<T, E>(&self, asked: &str, call: &Call<T, E>) {
        assert!(call.slot == self.number, "{asked}: a call of another slot");
        assert!(
            !call.is_answered,
            "{asked}: the answer of this call was taken"
        );
    }

    fn take_answer<T, E>(&mut self, call: &mut Call<T, E>) -> Option<Result<T, E>> {
        let answer = call.answer()?;
        self.events
            .retain(|event| !matches!(event, SlotEvent::Answered { call: id } if *id == call.id));
        Some(answer)
    }

    /// Takes the plugin forward while a move runs, [`is_moving`](Self::is_moving): before a save
    /// at quit. `Ok` says that the move is over, not that it worked: the call's answer, or a
    /// [`SlotEvent`] among those still to be taken, says how it ended.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](ErrorKind::InvalidInput) while a move runs, on a thread that has a
    /// [`SlotBlock`](crate::SlotBlock) of this slot.
    ///
    /// [`WrongThread`](ErrorKind::WrongThread) for a [`load`](Self::load) whose plugin has not
    /// come, on a thread that must not block for it, as for [`wait`](Self::wait). The load goes
    /// on.
    pub fn wait_while_moving(&mut self) -> Result<(), Error> {
        if self.is_moving() && self.slot.flags.has_block_here() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "wait_while_moving: this thread has a block of the slot",
            ));
        }
        self.wait_until(|slot| {
            if let Some((_, error)) = slot.blocked_load() {
                return Some(Err(error));
            }
            (!slot.is_moving()).then_some(Ok(()))
        })
    }

    fn wait_until<T>(&mut self, mut found: impl FnMut(&mut Self) -> Option<T>) -> T {
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        self.may_wait = true;
        loop {
            self.advance(&mut Context::from_waker(&waker));
            if let Some(found) = found(self) {
                // Whoever polled before left its waker with what was just polled with this one.
                self.waker.wake_by_ref();
                self.may_wait = false;
                return found;
            }
            std::thread::park();
        }
    }
}
