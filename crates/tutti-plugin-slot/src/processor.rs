//! The audio thread's side of a slot.

use std::fmt;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use tutti_buffers::{Float, PlanesMut};
use tutti_events::Timed;
use tutti_plugin_types::{
    Accepts, ErrorKind, Event, Output, ParamChange, ParamModulation, Process, ProcessError,
    ProcessStatus, PushError,
};
use tutti_units::Samples;

use crate::Instance;
use crate::fade::Joint;
use crate::knobs::{Knobs, SlotParams};
use crate::shared::{Playing, Shared};

/// Differs from an earlier one if something changed in between. It has no order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Epoch(u64);

/// Plays whichever instance is in the slot, on the audio thread.
///
/// You get one from [`PluginSlot::processor`](crate::PluginSlot::processor). The newest one that
/// has begun a block plays; an older one gets gaps.
///
/// Drop it outside the audio callback, or before its slot.
pub struct SlotProcessor<P: Instance, F: Float = f32> {
    slot: Arc<Shared<P::Processor<F>>>,
    knobs: Arc<Mutex<Knobs>>,
    params: SlotParams,
    number: u64,
    shape: u64,
    /// `Shared::raised` as the last block found it, if that one took everything.
    seen: Option<u64>,
    joint: Joint<F>,
}

impl<P: Instance, F: Float> fmt::Debug for SlotProcessor<P, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlotProcessor")
            .field("number", &self.number)
            .finish_non_exhaustive()
    }
}

impl<P: Instance, F: Float> Drop for SlotProcessor<P, F> {
    /// If it was the newest, an older one plays on.
    fn drop(&mut self) {
        let was_newest = self
            .slot
            .newest
            .compare_exchange(self.number, 0, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok();
        if was_newest {
            self.slot.wake_blocks();
        }
    }
}

/// Why a block cannot begin. What you have for it is still yours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Away {
    /// Another thread has the plugin for a moment.
    Busy,
    /// No instance now: none yet, between two, or it ended.
    Empty,
    /// This processor plays it no more: a newer one does, or it has other ports or parameters.
    /// Take a new one.
    Stale,
}

impl<P: Instance, F: Float> SlotProcessor<P, F> {
    pub(crate) fn new(
        slot: Arc<Shared<P::Processor<F>>>,
        knobs: Arc<Mutex<Knobs>>,
        params: SlotParams,
        number: u64,
        joint: Joint<F>,
    ) -> SlotProcessor<P, F> {
        let shape = slot.shape.load(Ordering::Relaxed);
        SlotProcessor {
            slot,
            knobs,
            params,
            number,
            shape,
            seen: None,
            joint,
        }
    }

    fn away(&self) -> Option<Away> {
        let is_stale = self.slot.newest.load(Ordering::Relaxed) > self.number
            || self.slot.shape.load(Ordering::Relaxed) != self.shape;
        is_stale.then_some(Away::Stale)
    }

    /// Takes the plugin for one block, and gives it the knobs turned by now. It never waits.
    ///
    /// # Errors
    ///
    /// A [`Gap`] when there is no plugin for this block: fill the outputs with it.
    pub fn try_begin(&mut self) -> Result<SlotBlock<'_, P, F>, Gap<'_, F>> {
        // Said before the lock is tried, so no block of an older one that begins after this takes
        // the lock; and looked at again under it.
        self.slot.newest.fetch_max(self.number, Ordering::Relaxed);
        if let Some(away) = self.away() {
            return Err(Gap::new(away, &mut self.joint));
        }
        let Some(playing) = self.slot.try_lock() else {
            return Err(Gap::new(Away::Busy, &mut self.joint));
        };
        Self::enter(
            playing,
            &self.slot,
            &self.knobs,
            (self.number, self.shape),
            &mut self.seen,
            &mut self.joint,
        )
    }

    /// Waits while another thread has the plugin, then does as [`try_begin`](Self::try_begin):
    /// for an offline render, never for an audio callback.
    ///
    /// Drop the [`SlotBlock`] before the thread that holds it calls the slot: a move waits for
    /// the block, so a [`wait`](crate::PluginSlot::wait) on that same thread would never end.
    ///
    /// # Errors
    ///
    /// Those of [`try_begin`](Self::try_begin) but [`Away::Busy`].
    pub fn begin(&mut self) -> Result<SlotBlock<'_, P, F>, Gap<'_, F>> {
        self.slot.newest.fetch_max(self.number, Ordering::Relaxed);
        if let Some(away) = self.away() {
            return Err(Gap::new(away, &mut self.joint));
        }
        let playing = self.slot.lock();
        Self::enter(
            playing,
            &self.slot,
            &self.knobs,
            (self.number, self.shape),
            &mut self.seen,
            &mut self.joint,
        )
    }

    fn enter<'a>(
        mut playing: MutexGuard<'a, Option<Playing<P::Processor<F>>>>,
        slot: &'a Shared<P::Processor<F>>,
        knobs: &Mutex<Knobs>,
        (number, shape): (u64, u64),
        seen: &'a mut Option<u64>,
        joint: &'a mut Joint<F>,
    ) -> Result<SlotBlock<'a, P, F>, Gap<'a, F>> {
        if slot.newest.load(Ordering::Relaxed) > number
            || slot.shape.load(Ordering::Relaxed) != shape
        {
            return Err(Gap::new(Away::Stale, joint));
        }
        // Before the knobs are looked at: what is turned after this is another count.
        let raised = slot.raised.load(Ordering::Acquire);
        let Some(now) = &mut *playing else {
            return Err(Gap::new(Away::Empty, joint));
        };
        // From here a value can be out of its cell and not in the plugin, until a block has played.
        *seen = None;
        let mut has_knobs = false;
        if let Ok(mut knobs) = knobs.try_lock() {
            let is_left = push_knobs::<P, F>(&mut knobs, &mut now.processor);
            has_knobs = true;
            // What no block can give, the slot's next look at the plugin does.
            if is_left && let Some(notifier) = slot.notifier.get() {
                notifier.notify();
            }
        }
        let epochs = (
            Epoch(slot.notes_epoch.load(Ordering::Relaxed)),
            Epoch(slot.values_epoch.load(Ordering::Acquire)),
        );
        Ok(SlotBlock {
            playing,
            slot,
            epochs,
            raised: has_knobs.then_some(raised),
            seen,
            joint,
        })
    }

    /// Whether a block would do something with no input and no event: a new instance, a knob or a
    /// value to give, a fade to finish. A host can rest a slot that answers `false`.
    #[must_use]
    pub fn has_work(&self) -> bool {
        let is_mine = self.slot.is_there.load(Ordering::Relaxed) && self.away().is_none();
        let is_raised = self.slot.raised.load(Ordering::Relaxed) != self.seen.unwrap_or(0);
        self.joint.is_fading() || (is_mine && (is_raised || self.params.has_writes()))
    }
}

/// Pushes every knob turned to `processor`, which its next block plays. Returns whether one was
/// refused, and so stays turned. Nothing here allocates, frees, locks or waits.
pub(crate) fn push_knobs<P: Instance, F: Float>(
    knobs: &mut Knobs,
    processor: &mut P::Processor<F>,
) -> bool {
    let mut is_left = false;
    knobs.take(|id, value| {
        let change = Timed::new(Samples::ZERO, ParamChange { id, value });
        let is_taken = P::push_param::<F>(processor, change).is_ok();
        is_left |= !is_taken;
        is_taken
    });
    is_left
}

/// A block with no plugin.
#[must_use = "the outputs are to be filled"]
pub struct Gap<'a, F: Float> {
    away: Away,
    joint: &'a mut Joint<F>,
}

impl<F: Float> fmt::Debug for Gap<'_, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gap")
            .field("away", &self.away)
            .finish_non_exhaustive()
    }
}

impl<'a, F: Float> Gap<'a, F> {
    fn new(away: Away, joint: &'a mut Joint<F>) -> Gap<'a, F> {
        Gap { away, joint }
    }

    /// Why there is no plugin.
    #[must_use]
    pub fn away(&self) -> Away {
        self.away
    }

    /// Fills the outputs with what the plugin played last, faded to silence. Returns whether only
    /// zeros were written.
    pub fn fill(self, audio_out: &mut [PlanesMut<'_, F>]) -> bool {
        for out in &mut *audio_out {
            out.silence();
        }
        self.joint.leave(audio_out)
    }

    /// Fades what the plugin played last into what you have written to the outputs, such as the
    /// dry input of an effect. When the plugin is back, the last frame of that is faded out.
    pub fn fade_into(self, audio_out: &mut [PlanesMut<'_, F>]) {
        self.joint.leave(audio_out);
    }
}

/// The plugin, for one block. Dropping it gives it back.
pub struct SlotBlock<'a, P: Instance, F: Float = f32> {
    playing: MutexGuard<'a, Option<Playing<P::Processor<F>>>>,
    slot: &'a Shared<P::Processor<F>>,
    epochs: (Epoch, Epoch),
    raised: Option<u64>,
    seen: &'a mut Option<u64>,
    joint: &'a mut Joint<F>,
}

impl<P: Instance, F: Float> fmt::Debug for SlotBlock<'_, P, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlotBlock").finish_non_exhaustive()
    }
}

#[expect(
    clippy::missing_panics_doc,
    reason = "a block is only made on a plugin, and the guard keeps it there"
)]
impl<P: Instance, F: Float> SlotBlock<'_, P, F> {
    fn playing(&mut self) -> &mut Playing<P::Processor<F>> {
        self.playing.as_mut().expect("a block is begun on a plugin")
    }

    /// Differs once the plugin's notes have been ended behind your back: another instance, a
    /// restart, a reset.
    #[must_use]
    pub fn notes_epoch(&self) -> Epoch {
        self.epochs.0
    }

    /// Differs once its values may not be those you pushed: the same, and a restore or a preset
    /// load.
    #[must_use]
    pub fn values_epoch(&self) -> Epoch {
        self.epochs.1
    }

    /// What the plugin takes of what is pushed to it.
    #[must_use]
    pub fn accepts(&self) -> &Accepts {
        let playing = self.playing.as_ref().expect("a block is begun on a plugin");
        P::accepts::<F>(&playing.processor)
    }

    /// Pushes an event for the next [`process_deadline`](Self::process_deadline).
    ///
    /// # Errors
    ///
    /// The event back, when the plugin does not take it.
    pub fn push_event<'e>(
        &mut self,
        event: Timed<Event<'e>>,
    ) -> Result<(), PushError<Timed<Event<'e>>>> {
        P::push_event::<F>(&mut self.playing().processor, event)
    }

    /// Pushes a change of a value.
    ///
    /// # Errors
    ///
    /// The change back, when the plugin does not take it.
    pub fn push_param(
        &mut self,
        change: Timed<ParamChange>,
    ) -> Result<(), PushError<Timed<ParamChange>>> {
        P::push_param::<F>(&mut self.playing().processor, change)
    }

    /// Pushes a modulation.
    ///
    /// # Errors
    ///
    /// The modulation back, when the plugin does not take it.
    pub fn push_modulation(
        &mut self,
        modulation: Timed<ParamModulation>,
    ) -> Result<(), PushError<Timed<ParamModulation>>> {
        P::push_modulation::<F>(&mut self.playing().processor, modulation)
    }

    /// Plays the block. The slot counts the instance's `steady_time` itself.
    ///
    /// A plugin in a server that has not answered by `deadline` is late. A block in this process
    /// cannot be cut short, so `deadline` does nothing for one.
    ///
    /// A block that fails or is late is filled as [`Gap::fill`] does. A late one has what was
    /// pushed, and its notes go on. A refused one did not play, so the plugin is reset and the
    /// epochs differ.
    ///
    /// # Errors
    ///
    /// Those of the hosting's own block.
    pub fn process_deadline(
        &mut self,
        block: Process<'_, '_, '_, F>,
        deadline: Instant,
        out: &mut Output,
    ) -> Result<ProcessStatus, ProcessError> {
        let Playing {
            processor,
            steady_time,
            latency,
        } = self.playing.as_mut().expect("a block is begun on a plugin");
        // The outputs are lent to the plugin, then to the fade.
        let mut lent = Process::new(block.frames);
        lent.steady_time = Some(*steady_time);
        lent.transport = block.transport;
        lent.audio_in = block.audio_in;
        lent.audio_out = &mut *block.audio_out;
        *steady_time += block.frames;
        let played = P::process::<F>(processor, lent, deadline, out);
        if played.is_ok() {
            self.joint.follow(block.audio_out, *latency);
        } else {
            for out in &mut *block.audio_out {
                out.silence();
            }
            self.joint.leave(block.audio_out);
        }
        match &played {
            Ok(_) => {
                if !P::has_pending_values::<F>(processor) {
                    *self.seen = self.raised;
                }
            }
            Err(error) if error.kind() == ErrorKind::TimedOut => {}
            Err(_) => {
                P::reset::<F>(processor);
                self.slot.begin_epochs();
            }
        }
        if P::has_news::<F>(processor)
            && let Some(notifier) = self.slot.notifier.get()
        {
            notifier.notify();
        }
        played
    }
}
