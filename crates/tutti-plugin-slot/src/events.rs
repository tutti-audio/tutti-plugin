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
    /// A plugin in a server wakes it by itself. A plugin in this process needs both of these
    /// first, since what it says can come from the audio callback:
    ///
    /// ```no_run
    /// # fn example<P: tutti_plugin_slot::Instance>(
    /// #     slot: &mut tutti_plugin_slot::PluginSlot<P>,
    /// #     notifiers: &tutti_rt_notify::Notifiers,
    /// #     host: tutti_plugin_types::Host,
    /// # ) {
    /// let notifier = slot.notifier(notifiers);
    /// let host = host.with_notify(move || notifier.notify());
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// For a plugin in this process, when [`notifier`](Self::notifier) has not been asked for:
    /// nothing would ever wake the task. Give the `Host` you load with its
    /// [`with_notify`](tutti_plugin_types::Host::with_notify) function too, or what the plugin
    /// says between your calls waits until the next block.
    pub fn poll_next_event(&mut self, cx: &mut Context<'_>) -> Poll<SlotEvent> {
        assert!(
            !P::NEEDS_NOTIFIER || self.listener.is_some(),
            "poll_next_event: nothing wakes this task for a plugin in this process. Ask for \
             `PluginSlot::notifier` first, and give its `notify` to `Host::with_notify`."
        );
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

    /// The wake of this slot's news, for [`poll_next_event`](Self::poll_next_event). The slot's
    /// blocks notify it. Give it also to the `Host` a plugin in this process is loaded with, as
    /// [`with_notify`](tutti_plugin_types::Host::with_notify): the slot cannot do that itself, and
    /// both are needed.
    ///
    /// ```no_run
    /// # fn example<P: tutti_plugin_slot::Instance>(
    /// #     slot: &mut tutti_plugin_slot::PluginSlot<P>,
    /// #     notifiers: &tutti_rt_notify::Notifiers,
    /// #     host: tutti_plugin_types::Host,
    /// # ) {
    /// let notifier = slot.notifier(notifiers);
    /// let host = host.with_notify(move || notifier.notify());
    /// # }
    /// ```
    ///
    /// Every call returns the same one, from the `notifiers` of the first.
    pub fn notifier(&mut self, notifiers: &Notifiers) -> Notifier {
        if let Some(notifier) = self.slot.notifier.get() {
            return notifier.clone();
        }
        let (notifier, listener) = notifiers.notifier();
        self.listener = Some(listener);
        self.slot.notifier.get_or_init(|| notifier).clone()
    }

    /// Takes the plugin forward until `call` is answered. Other events wait to be taken.
    ///
    /// # Errors
    ///
    /// The call's own, and [`InvalidInput`](ErrorKind::InvalidInput) for a call whose answer you
    /// have taken as an event, or one of another slot.
    pub fn wait<T>(&mut self, call: Call<T>) -> Result<T, Error> {
        self.wait_until(|slot| {
            let at = slot.events.iter().position(
                |event| matches!(event, SlotEvent::Answered { call: id, .. } if *id == call.id),
            );
            if let Some(SlotEvent::Answered { answer, .. }) =
                at.and_then(|at| slot.events.remove(at))
            {
                return Some(answer.and_then(|answer| {
                    (call.take)(answer).ok_or_else(|| {
                        Error::new(ErrorKind::InvalidInput, "wait: a call of another slot")
                    })
                }));
            }
            (!slot.is_open(call.id)).then(|| {
                Err(Error::new(
                    ErrorKind::InvalidInput,
                    "wait: the call was answered already, by an event",
                ))
            })
        })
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
