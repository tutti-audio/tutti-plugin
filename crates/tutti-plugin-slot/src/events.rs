//! How the app gets what a slot says, and waits for it.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker, ready};

use tutti_buffers::Float;
use tutti_plugin_types::{Error, ErrorKind};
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
    /// [`in_process`](Self::in_process) set up.
    pub fn poll_next_event(&mut self, cx: &mut Context<'_>) -> Poll<SlotEvent> {
        self.waker.clone_from(cx.waker());
        loop {
            self.advance(cx);
            if let Some(event) = self.events.pop_front() {
                return Poll::Ready(event);
            }
            let Some(listener) = &mut self.listener else {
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

    /// The answer of `call`, or the call back while it runs. It never waits.
    ///
    /// # Errors
    ///
    /// The call, while it is not answered. The answer itself is the call's own `Result`, which is
    /// [`InvalidInput`](ErrorKind::InvalidInput) for a call of another slot.
    pub fn try_wait<T>(&mut self, call: Call<T>) -> Result<Result<T, Error>, Call<T>> {
        self.go_on();
        match self.take_answer(&call) {
            Some(answer) => Ok(answer),
            None => Err(call),
        }
    }

    /// Takes the plugin forward until `call` is answered. Other events wait to be taken.
    ///
    /// # Errors
    ///
    /// The call's own, and [`InvalidInput`](ErrorKind::InvalidInput) for a call of another slot.
    pub fn wait<T>(&mut self, call: Call<T>) -> Result<T, Error> {
        self.wait_until(|slot| slot.take_answer(&call))
    }

    fn take_answer<T>(&mut self, call: &Call<T>) -> Option<Result<T, Error>> {
        if call.slot != self.number {
            return Some(Err(Error::new(
                ErrorKind::InvalidInput,
                "wait: a call of another slot",
            )));
        }
        let answer = call.answer()?;
        self.events
            .retain(|event| !matches!(event, SlotEvent::Answered { call: id } if *id == call.id));
        Some(answer)
    }

    /// Takes the plugin forward until the slot [`is_ready`](Self::is_ready): before a save at
    /// quit. How the move ended is among the events.
    pub fn wait_until_ready(&mut self) {
        self.wait_until(|slot| slot.is_ready().then_some(()));
    }

    fn wait_until<T>(&mut self, mut found: impl FnMut(&mut Self) -> Option<T>) -> T {
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        loop {
            self.advance(&mut Context::from_waker(&waker));
            if let Some(found) = found(self) {
                // Whoever polled before left its waker with what was just polled with this one.
                self.waker.wake_by_ref();
                return found;
            }
            std::thread::park();
        }
    }
}
