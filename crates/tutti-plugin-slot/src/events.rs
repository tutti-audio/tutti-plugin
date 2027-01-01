//! How the app gets what a slot says, and waits for it.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker, ready};

use tutti_buffers::Float;
use tutti_plugin_types::{Error, ErrorKind, TryWaitError};
use tutti_rt_notify::{Notifier, Notifiers};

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
    /// A plugin in a server wakes it by itself, and one in this process through what
    /// `in_process` set up.
    pub fn poll_next_event(&mut self, cx: &mut Context<'_>) -> Poll<SlotEvent> {
        self.waker.clone_from(cx.waker());
        loop {
            self.advance(cx);
            if let Some(event) = self.events.pop_front() {
                return Poll::Ready(event);
            }
            let Some(listener) = &mut self.listener else {
                // Nothing tells the task when the block that is in the way is gone.
                if self.is_blocked {
                    cx.waker().wake_by_ref();
                }
                return Poll::Pending;
            };
            // Keeps the waker, then looks at the flag again: news from before is not missed.
            ready!(pin!(listener.notified()).poll(cx));
        }
    }

    /// Makes the notifier that the slot's blocks, and a plugin in this process, wake a task by.
    pub(crate) fn listen(&mut self, notifiers: &Notifiers) -> Notifier {
        let (notifier, listener) = notifiers.notifier();
        self.listener = Some(listener);
        self.slot.notifier.get_or_init(|| notifier).clone()
    }

    /// The answer of `call`, if it has one. It never waits.
    ///
    /// # Errors
    ///
    /// [`Pending`](TryWaitError::Pending) while the call runs: try again.
    /// [`Failed`](TryWaitError::Failed) with the call's own error, and with
    /// [`InvalidInput`](ErrorKind::InvalidInput) for a call of another slot and for one whose
    /// answer was taken.
    pub fn try_wait<T>(&mut self, call: &mut Call<T>) -> Result<T, TryWaitError<Error>> {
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
    /// The call's own. [`InvalidInput`](ErrorKind::InvalidInput) for a call of another slot, for
    /// one whose answer was taken, and on a thread that has a [`SlotBlock`](crate::SlotBlock) of
    /// this slot, which would wait for itself: the call goes on, and its answer is lost.
    pub fn wait<T>(&mut self, mut call: Call<T>) -> Result<T, Error> {
        if let Some(answer) = self.take_answer(&mut call) {
            return answer;
        }
        if self.slot.flags.has_block_here() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "wait: this thread has a block of the slot",
            ));
        }
        self.wait_until(|slot| slot.take_answer(&mut call))
    }

    fn take_answer<T>(&mut self, call: &mut Call<T>) -> Option<Result<T, Error>> {
        let refusal = if call.slot != self.number {
            Some("wait: a call of another slot")
        } else if call.is_answered {
            Some("wait: the answer of this call was taken")
        } else {
            None
        };
        if let Some(refusal) = refusal {
            return Some(Err(Error::new(ErrorKind::InvalidInput, refusal)));
        }
        let answer = call.answer()?;
        self.events
            .retain(|event| !matches!(event, SlotEvent::Answered { call: id } if *id == call.id));
        Some(answer)
    }

    /// Takes the plugin forward until the slot [`is_ready`](Self::is_ready): before a save at
    /// quit. How the move ended is among the events.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](ErrorKind::InvalidInput) while a move runs, on a thread that has a
    /// [`SlotBlock`](crate::SlotBlock) of this slot.
    pub fn wait_until_ready(&mut self) -> Result<(), Error> {
        if !self.is_ready() && self.slot.flags.has_block_here() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "wait_until_ready: this thread has a block of the slot",
            ));
        }
        self.wait_until(|slot| slot.is_ready().then_some(()));
        Ok(())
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
