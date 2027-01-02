//! The audio thread's side of a slot.

use std::fmt;
use std::sync::atomic::Ordering;
use std::sync::{Arc, MutexGuard};
use std::time::Instant;

use tutti_buffers::{Float, MaxBlock, PlanesMut};
use tutti_events::Timed;
use tutti_plugin_types::{
    Accepts, Capacity, ErrorKind, Event, Output, ParamChange, ParamModulation, Process,
    ProcessError, ProcessStatus, ProcessorCounts, PushError, PushErrorKind,
};
use tutti_units::{Losses, Samples, Tail};

use crate::Instance;
use crate::fade::Joint;
use tutti_rt_lock::Mutex;

use crate::handover::{Handover, NOT_YET, PlayingProcessor, ProcessorPlace, Unsent};
use crate::kept::Kept;
use crate::knobs::Knobs;
use crate::width::AnyProcessor;

/// Differs from an earlier one if something changed in between. It has no order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Epoch(pub(crate) u64);

/// Plays whichever instance is in the slot, on the audio thread.
///
/// You get one from [`PluginSlot::processor`](crate::PluginSlot::processor). The newest one that
/// has begun a block plays; an older one gets gaps.
///
/// A new one goes on where the last one was: when the block before was heard from the same
/// instance, there is no fade, also as a graph is built again. The slot's first block of all goes
/// out as the plugin made it, with no fade in. A fade in follows a gap, and another instance taking
/// the place of one. A processor whose first block is a gap has nothing to fade out.
///
/// Dropping one frees memory, so drop it outside the audio callback: send an old one back to the
/// thread that made it.
pub struct SlotProcessor<P: Instance, F: Float = f32> {
    slot: Arc<Handover<AnyProcessor<P, F>>>,
    knobs: Arc<Mutex<Knobs>>,
    number: u64,
    shape: u64,
    /// `Handover::raised` as the last block found it, if that one took everything.
    seen: Option<u64>,
    /// The instance its last block played.
    instance: Option<u64>,
    joint: Joint<F>,
    /// What was pushed for blocks that were not played.
    kept: Kept,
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
    /// This processor plays it no more: a newer one does, or it has other ports or another
    /// layout. Take a new one.
    Stale,
}

impl<P: Instance, F: Float> SlotProcessor<P, F> {
    pub(crate) fn new(
        slot: Arc<Handover<AnyProcessor<P, F>>>,
        knobs: Arc<Mutex<Knobs>>,
        number: u64,
        joint: Joint<F>,
        capacity: Capacity,
    ) -> SlotProcessor<P, F> {
        let shape = slot.shape.load(Ordering::Relaxed);
        let kept = Kept::new(capacity, Epoch(slot.notes_epoch.load(Ordering::Relaxed)));
        SlotProcessor {
            slot,
            knobs,
            number,
            shape,
            seen: None,
            instance: None,
            joint,
            kept,
        }
    }

    fn away(&self) -> Option<Away> {
        let is_stale = self.slot.newest.load(Ordering::Relaxed) > self.number
            || self.slot.shape.load(Ordering::Relaxed) != self.shape;
        is_stale.then_some(Away::Stale)
    }

    /// The events that were kept for a later block and then dropped, in all, by every processor
    /// of the slot: the notes ended before there was one, the plugin left, or another processor
    /// played the plugin first. It only grows. Those of a processor that is gone are counted when
    /// the next one has a block or a gap.
    #[must_use]
    pub fn events_dropped(&self) -> Losses {
        Losses::refused(self.slot.unsent.dropped())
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
            return Err(Gap::new(away, &self.slot, &mut self.joint));
        }
        let Some(place) = self.slot.try_lock() else {
            return Err(busy_gap(
                &self.slot,
                self.number,
                &mut self.joint,
                &mut self.kept,
            ));
        };
        Self::enter(
            place,
            &self.slot,
            &self.knobs,
            (self.number, self.shape),
            (&mut self.seen, &mut self.instance),
            (&mut self.joint, &mut self.kept),
        )
    }

    /// Waits while another thread has the plugin, then does as [`try_begin`](Self::try_begin):
    /// for an offline render, never for an audio callback. In a debug build it panics where it
    /// would wait inside a `RealtimeScope`, as an audio callback is marked.
    ///
    /// Drop the [`SlotBlock`] before the thread that holds it calls
    /// [`wait`](crate::PluginSlot::wait): a move needs the plugin back, so `wait` returns an error
    /// there.
    ///
    /// # Errors
    ///
    /// Those of [`try_begin`](Self::try_begin). [`Away::Busy`] only when this thread has a block
    /// of the slot already.
    pub fn begin(&mut self) -> Result<SlotBlock<'_, P, F>, Gap<'_, F>> {
        self.slot.newest.fetch_max(self.number, Ordering::Relaxed);
        if let Some(away) = self.away() {
            return Err(Gap::new(away, &self.slot, &mut self.joint));
        }
        if self.slot.flags.has_block_here() {
            return Err(busy_gap(
                &self.slot,
                self.number,
                &mut self.joint,
                &mut self.kept,
            ));
        }
        // Only where it has to wait, which is not allowed in a `RealtimeScope`.
        let place = self.slot.try_lock().unwrap_or_else(|| self.slot.lock());
        Self::enter(
            place,
            &self.slot,
            &self.knobs,
            (self.number, self.shape),
            (&mut self.seen, &mut self.instance),
            (&mut self.joint, &mut self.kept),
        )
    }

    fn enter<'a>(
        mut place: MutexGuard<'a, ProcessorPlace<AnyProcessor<P, F>>>,
        slot: &'a Handover<AnyProcessor<P, F>>,
        knobs: &'a Mutex<Knobs>,
        (number, shape): (u64, u64),
        (seen, instance): (&'a mut Option<u64>, &mut Option<u64>),
        (joint, kept): (&'a mut Joint<F>, &'a mut Kept),
    ) -> Result<SlotBlock<'a, P, F>, Gap<'a, F>> {
        if slot.newest.load(Ordering::Relaxed) > number
            || slot.shape.load(Ordering::Relaxed) != shape
        {
            return Err(Gap::new(Away::Stale, slot, joint));
        }
        // Before the knobs are looked at: what is turned after this is another count.
        let raised = slot.raised.load(Ordering::Acquire);
        let now_instance = place.instance;
        // This processor's events wait no more; had another left them, that one counted them.
        if !slot.unsent.take(number) {
            kept.clear();
        }
        let held = &mut *place;
        let pedals = &mut held.pedals;
        let Some(now) = held
            .playing
            .as_mut()
            .filter(|_| slot.is_there.load(Ordering::Relaxed))
        else {
            let dropped = kept.drop_all();
            slot.unsent.count_dropped(dropped);
            slot.unsent.drop_left();
            slot.unsent.take_rest_due();
            return Err(silent_gap(slot, joint, Away::Empty));
        };
        // Another processor kept events and this one plays first: nobody knows what they would
        // have ended, so the plugin comes to rest, and whoever holds a record of notes is told.
        slot.end_what_was_left();
        if slot.unsent.take_rest_due() {
            now.processor.end_notes();
        }
        // A block that failed after its deadline ends the notes as one that failed in time.
        if now.processor.take_late_failure() {
            now.processor.reset();
            slot.begin_epochs();
        }
        let has_changed = instance
            .replace(now_instance)
            .is_some_and(|before| before != now_instance);
        // A processor that takes over from another, as that of a graph built again, does not fade
        // in what was heard all along.
        // Where nothing at all was heard from the place, there is nothing to join.
        let heard = slot.heard.load(Ordering::Relaxed);
        if heard == now_instance || heard == NOT_YET {
            joint.go_on();
        } else if has_changed {
            joint.change_instance();
        }
        // A plugin that was activated again may have kept its voices and pedals, and the new
        // activation knows of neither.
        if now.needs_rest {
            now.processor.reset();
        }
        // What earlier blocks did not get to the plugin goes first, at this block's start, and
        // before the knobs are pushed, which clearing would undo. One the plugin does not take is
        // counted by its hosting.
        let dropped = kept.follow(Epoch(slot.notes_epoch.load(Ordering::Relaxed)));
        slot.unsent.count_dropped(dropped);
        // The hosting may still have what a refused block left.
        if kept.len() > 0 {
            now.processor.clear_input();
        }
        // Before what is kept: a pedal put down since is to stay down. Again at each block until
        // one has reached the plugin.
        if now.needs_rest {
            for event in pedals.lifts() {
                // One that does not fit is counted by the hosting.
                let _ = now.processor.push_event(event);
            }
        }
        if kept.len() > 0 {
            kept.replay(|event| {
                pedals.push_down(&event.value);
                now.processor.push_event(event).is_ok()
            });
        }
        let carried = kept.len();
        now.processor.keep_events();
        // From here a value can be out of its cell and not in the plugin, until a block has played.
        *seen = None;
        slot.flags.begin_block();
        let mut has_knobs = false;
        let mut has_values_on_way = false;
        if let Some(mut knobs) = knobs.try_lock() {
            // What an earlier block dropped is turned again by this take: the control side is not
            // to do that to what this one has.
            let is_value_dropped = slot.flags.take_value_dropped();
            has_values_on_way =
                push_knobs::<P, F>(&mut knobs, is_value_dropped, &mut now.processor);
            if has_values_on_way {
                slot.flags.set_value_on_way();
            }
            has_knobs = true;
            // What no block can give, the slot's next look at the plugin does.
            if knobs.has_writes() {
                slot.notifier.notify();
            }
        }
        let epochs = (
            Epoch(slot.notes_epoch.load(Ordering::Relaxed)),
            Epoch(slot.values_epoch.load(Ordering::Acquire)),
        );
        Ok(SlotBlock {
            number,
            kept,
            carried,
            has_run: false,
            place: Some(place),
            slot,
            knobs,
            epochs,
            raised: has_knobs.then_some(raised),
            has_values_on_way,
            has_input: has_values_on_way || carried > 0,
            is_sent: false,
            seen,
            joint,
        })
    }

    /// Whether a block would do something with no input and no event: a new instance, a knob or a
    /// value to give, a fade to run, such as that of a plugin that has just gone. A
    /// host can rest a slot that answers `false`.
    #[must_use]
    pub fn has_work(&self) -> bool {
        let is_mine = self.slot.is_there.load(Ordering::Relaxed) && self.away().is_none();
        if !is_mine {
            return self.joint.is_fading() || self.joint.is_sounding();
        }
        let is_raised = self.slot.raised.load(Ordering::Relaxed) != self.seen.unwrap_or(0);
        let has_writes = match self.knobs.try_lock() {
            Some(knobs) => knobs.has_writes(),
            None => true,
        };
        self.joint.is_fading() || is_raised || has_writes || self.kept.len() > 0
    }
}

/// No block, for the processor that plays: silence is then what was last heard of the place.
fn silent_gap<'a, B, F: Float>(
    slot: &Handover<B>,
    joint: &'a mut Joint<F>,
    away: Away,
) -> Gap<'a, F> {
    slot.heard.store(0, Ordering::Relaxed);
    Gap::new(away, slot, joint)
}

/// No block for the moment, as another thread has the plugin: events can be pushed all the same.
fn busy_gap<'a, B, F: Float>(
    slot: &'a Handover<B>,
    number: u64,
    joint: &'a mut Joint<F>,
    kept: &'a mut Kept,
) -> Gap<'a, F> {
    // What another processor has left is counted, and is not to be given after all.
    if !slot.unsent.take(number) {
        kept.clear();
    }
    // Before this gap takes an event: what others left has ended the notes, if they had any.
    slot.end_what_was_left();
    let epoch = slot.notes_epoch.load(Ordering::Relaxed);
    let dropped = kept.follow(Epoch(epoch));
    slot.unsent.count_dropped(dropped);
    // Said again, as the swap above took it.
    if kept.len() > 0 && !slot.unsent.add(number, kept.len(), epoch) {
        kept.clear();
    }
    let mut gap = silent_gap(slot, joint, Away::Busy);
    gap.kept = Some(Keep {
        kept,
        unsent: &slot.unsent,
        number,
        epoch,
    });
    gap
}

/// Pushes every knob turned to `processor`, which its next block plays; what it refuses stays
/// turned. Returns whether anything is on its way. Nothing here allocates, frees, locks or
/// waits.
fn push_knobs<P: Instance, F: Float>(
    knobs: &mut Knobs,
    is_value_dropped: bool,
    processor: &mut AnyProcessor<P, F>,
) -> bool {
    knobs.take_for_block(is_value_dropped, |id, value| {
        let change = Timed::new(Samples::ZERO, ParamChange { id, value });
        processor.push_param(change).is_ok()
    })
}

/// A block with no plugin.
#[must_use = "the outputs are to be filled"]
pub struct Gap<'a, F: Float> {
    away: Away,
    notes_epoch: Epoch,
    joint: &'a mut Joint<F>,
    /// With [`Away::Busy`], where events go until the next block.
    kept: Option<Keep<'a>>,
}

/// Where a busy gap keeps events, and where it says that it does.
struct Keep<'a> {
    kept: &'a mut Kept,
    unsent: &'a Unsent,
    number: u64,
    epoch: u64,
}

impl<F: Float> fmt::Debug for Gap<'_, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gap")
            .field("away", &self.away)
            .finish_non_exhaustive()
    }
}

impl<'a, F: Float> Gap<'a, F> {
    fn new<B>(away: Away, slot: &Handover<B>, joint: &'a mut Joint<F>) -> Gap<'a, F> {
        Gap {
            away,
            notes_epoch: Epoch(slot.notes_epoch.load(Ordering::Relaxed)),
            joint,
            kept: None,
        }
    }

    /// Why there is no plugin.
    #[must_use]
    pub fn away(&self) -> Away {
        self.away
    }

    /// [`SlotBlock::notes_epoch`], as it is for what is pushed to this gap: where the notes have
    /// ended, it differs already here. Read it before you push a note.
    ///
    /// What you push comes after the plugin is put at rest for those. It can still be lost: where
    /// an older processor's block ends after your push and leaves events not given, the next
    /// block drops them and yours, counted, and the epoch moves again.
    #[must_use]
    pub fn notes_epoch(&self) -> Epoch {
        self.notes_epoch
    }

    /// Keeps an event for the next block, when the plugin is only [busy](Away::Busy): it goes
    /// first in that block, after those kept before it. Its offset is not kept: all of them are
    /// at the block's first frame, and are ordered there as [`SlotBlock::push_event`] says. They are dropped if the notes end before, as when another
    /// instance takes the place or a restore ends them: see
    /// [`notes_epoch`](SlotBlock::notes_epoch).
    ///
    /// Whether the plugin takes it at all is seen when it is given, and one it does not take is
    /// then counted in [`SlotBlock::counts`]. Those that are dropped are counted in
    /// [`SlotProcessor::events_dropped`].
    ///
    /// Should another processor of the slot play the plugin before this one does, as a graph
    /// built again, they are dropped, and that one puts the plugin at rest as
    /// [`SlotBlock::end_notes`] does and moves the notes epoch.
    ///
    /// # Errors
    ///
    /// The event back: [`Full`](PushErrorKind::Full) when a block would have no room for it, and
    /// [`NoPlugin`](PushErrorKind::NoPlugin) for a gap of another kind, where there is no plugin
    /// for it.
    pub fn push_event<'e>(
        &mut self,
        event: Timed<Event<'e>>,
    ) -> Result<(), PushError<Timed<Event<'e>>>> {
        match &mut self.kept {
            Some(keep) => {
                keep.kept.push(event)?;
                if !keep.unsent.add(keep.number, 1, keep.epoch) {
                    keep.kept.clear();
                }
                Ok(())
            }
            None => Err(PushError::new(PushErrorKind::NoPlugin, event)),
        }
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

/// The plugin, for one block. [`process_deadline`](Self::process_deadline) plays it and takes it,
/// so it plays once:
///
/// ```compile_fail,E0382
/// # use std::time::Instant;
/// # use tutti_plugin_slot::{Instance, SlotBlock};
/// # use tutti_plugin_types::{Output, Process};
/// fn twice<P: Instance>(
///     mut block: SlotBlock<'_, P>,
///     first: Process<'_, '_, '_, f32>,
///     second: Process<'_, '_, '_, f32>,
///     out: &mut Output,
/// ) {
///     let _ = block.process_deadline(first, Instant::now(), out);
///     let _ = block.process_deadline(second, Instant::now(), out);
/// }
/// ```
///
/// Dropping it gives it back.
///
/// What is pushed to it belongs to this block: if it is dropped without
/// [`process_deadline`](Self::process_deadline), that is forgotten, and the knob values it took
/// go with a later one.
pub struct SlotBlock<'a, P: Instance, F: Float = f32> {
    /// `None` only while it is dropped.
    place: Option<MutexGuard<'a, ProcessorPlace<AnyProcessor<P, F>>>>,
    slot: &'a Handover<AnyProcessor<P, F>>,
    /// The processor's.
    number: u64,
    knobs: &'a Mutex<Knobs>,
    epochs: (Epoch, Epoch),
    raised: Option<u64>,
    /// It took knob values for the plugin.
    has_values_on_way: bool,
    /// Something was pushed and the processor has not processed it.
    has_input: bool,
    /// The plugin has what was pushed.
    is_sent: bool,
    seen: &'a mut Option<u64>,
    joint: &'a mut Joint<F>,
    kept: &'a mut Kept,
    /// How many of `kept` are of earlier blocks.
    carried: usize,
    /// `process_deadline` has been through.
    has_run: bool,
}

impl<P: Instance, F: Float> fmt::Debug for SlotBlock<'_, P, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlotBlock").finish_non_exhaustive()
    }
}

impl<P: Instance, F: Float> Drop for SlotBlock<'_, P, F> {
    /// What was pushed belongs to this block: unplayed, it is forgotten. The knob values it took
    /// are then turned again, whatever becomes of the processor.
    fn drop(&mut self) {
        if !self.has_run {
            self.kept.truncate(self.carried);
        }
        // Said while the plugin is still this block's: whoever takes it next finds it.
        if self.kept.len() > 0 {
            let epoch = self.slot.notes_epoch.load(Ordering::Relaxed);
            if !self.slot.unsent.add(self.number, self.kept.len(), epoch) {
                self.kept.clear();
            }
        }
        if self.has_input
            && let Some(now) = self.place.as_mut().and_then(|place| place.playing.as_mut())
        {
            now.processor.clear_input();
        }
        let mut has_news = false;
        if self.has_values_on_way {
            has_news = !self.is_sent;
            match self.knobs.try_lock() {
                Some(mut knobs) if self.is_sent => knobs.values_sent(),
                Some(mut knobs) => knobs.turn_unsent_again(),
                // Whoever looks at the knobs next does it.
                None if !self.is_sent => self.slot.flags.set_value_dropped(),
                None => {}
            }
            self.slot.flags.clear_value_on_way();
        }
        self.slot.flags.leave_block();
        self.place = None;
        if self.slot.flags.end_block() || has_news {
            self.slot.notifier.notify();
        }
    }
}

#[expect(
    clippy::missing_panics_doc,
    reason = "a block is only made on a plugin, and the guard keeps it there"
)]
impl<P: Instance, F: Float> SlotBlock<'_, P, F> {
    fn place_processor(&self) -> &PlayingProcessor<AnyProcessor<P, F>> {
        self.place
            .as_ref()
            .and_then(|place| place.playing.as_ref())
            .expect("a block is begun on a plugin")
    }

    fn playing(&mut self) -> &mut PlayingProcessor<AnyProcessor<P, F>> {
        self.place
            .as_mut()
            .and_then(|place| place.playing.as_mut())
            .expect("a block is begun on a plugin")
    }

    /// What this instance's processor has lost, refused or given otherwise than pushed, in all. An
    /// event that is kept for a later block is not lost, and one that is kept and then dropped is
    /// in [`SlotProcessor::events_dropped`].
    #[must_use]
    pub fn counts(&self) -> ProcessorCounts {
        self.place_processor().processor.counts()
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
        let playing = self
            .place
            .as_ref()
            .and_then(|place| place.playing.as_ref())
            .expect("a block is begun on a plugin");
        playing.processor.accepts()
    }

    /// The most frames this block can have. [`configure`](crate::PluginSlot::configure) can
    /// change it while this processor plays on.
    #[must_use]
    pub fn max_block(&self) -> MaxBlock {
        self.place
            .as_ref()
            .and_then(|place| place.playing.as_ref())
            .expect("a block is begun on a plugin")
            .max_block
    }

    /// The plugin's tail, as its last activation or
    /// [`Notice::TailChanged`](tutti_plugin_types::Notice::TailChanged) had it.
    ///
    /// An instrument may report a tail of 0 and still have a release: before you leave the plugin
    /// out, look at whether a note sounds and whether its output is quiet too.
    #[must_use]
    pub fn tail(&self) -> Tail {
        self.slot.tail()
    }

    /// Ends every note that is sounding at the start of this block, and lifts the sustain,
    /// sostenuto and soft pedals pushed to the plugin, so that the instrument comes to rest. It
    /// leaves the sound the plugin still has: releases and tails go on. A VST 3 plugin has a
    /// pedal as the parameter it maps it to; one pressed in its own window is not known. Where
    /// that parameter is also a knob, the plugin has it at 0 after this, as after a release you
    /// push, and the knob keeps its value: it is not given again until it is turned, or to
    /// another instance.
    ///
    /// For whoever drives a plugin and no longer knows which notes were started on it. All of
    /// this comes before what the block pushes, wherever in your code you call it. A block
    /// dropped unplayed leaves the note-offs to the next one.
    pub fn end_notes(&mut self) {
        self.playing().processor.end_notes();
    }

    /// Pushes an event for the next [`process_deadline`](Self::process_deadline).
    ///
    /// Events of one frame go in the order pushed, but a key struck again is released first, and
    /// a note starts with the controllers of its frame unless a Note Off or a choke lies between. A channel mode message that ends notes (controllers 120 and 123 to 127) stays where
    /// it was pushed. A VST 3 plugin has a mapped controller,
    /// a pedal among them, as a parameter: see its processor's `push_event` for what that cannot
    /// order.
    ///
    /// # Errors
    ///
    /// The event back, when the plugin does not take it.
    pub fn push_event<'e>(
        &mut self,
        event: Timed<Event<'e>>,
    ) -> Result<(), PushError<Timed<Event<'e>>>> {
        self.has_input = true;
        let pushed = event.value;
        self.playing().processor.push_event(event)?;
        if let Some(place) = &mut self.place {
            place.pedals.push_down(&pushed);
        }
        // Kept too, until the block is played. There is room for all that a block takes.
        self.kept.record(event)
    }

    /// Pushes a change of a value.
    ///
    /// For a parameter that has a knob, name it in
    /// [`PluginSlot::set_driven`](crate::PluginSlot::set_driven) too. Its knob otherwise does not
    /// have what you pushed.
    ///
    /// # Errors
    ///
    /// The change back, when the plugin does not take it.
    pub fn push_param(
        &mut self,
        change: Timed<ParamChange>,
    ) -> Result<(), PushError<Timed<ParamChange>>> {
        self.has_input = true;
        self.playing().processor.push_param(change)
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
        self.has_input = true;
        self.playing().processor.push_modulation(modulation)
    }

    /// Plays the block and gives the plugin back. The slot counts the instance's `steady_time`
    /// itself.
    ///
    /// A plugin in a server that has not answered by `deadline` is late. A block in this process
    /// cannot be cut short, so `deadline` does nothing for one.
    ///
    /// A block that fails or is late is filled as [`Gap::fill`] does. The events of a late one
    /// were sent, and are not given again; its notes go on. Should it fail after all, the plugin
    /// is reset at the next block that finds it out, whose epochs differ. Notes go on too when the plugin was
    /// given nothing, as while it has not finished a late block ([`Busy`](ErrorKind::Busy)) or
    /// for a block that does not fit. The events pushed then go first in the next block, in order
    /// and all at its first frame, unless the notes end before
    /// ([`notes_epoch`](Self::notes_epoch)). They have the room of one block, so a caller whose
    /// blocks never fit ends with pushes that answer [`Full`](PushErrorKind::Full).
    ///
    /// A plugin that fails in a block may have played it in part: it is reset, and the next
    /// block's epochs differ. The knob values of a block that the plugin did not take go with a
    /// later one. Parameter changes and modulations pushed for such a block are not kept.
    ///
    /// # Errors
    ///
    /// Those of the hosting's own block.
    pub fn process_deadline(
        mut self,
        block: Process<'_, '_, '_, F>,
        deadline: Instant,
        out: &mut Output,
    ) -> Result<ProcessStatus, ProcessError> {
        let place = self.place.as_mut().expect("a block is begun on a plugin");
        let instance = place.instance;
        let ProcessorPlace {
            playing, pedals, ..
        } = &mut **place;
        let PlayingProcessor {
            processor,
            steady_time,
            latency,
            max_block: _,
            needs_rest,
        } = playing.as_mut().expect("a block is begun on a plugin");
        // The outputs are lent to the plugin, then to the fade.
        let mut lent = Process::new(block.frames);
        lent.steady_time = Some(*steady_time);
        lent.transport = block.transport;
        lent.audio_in = block.audio_in;
        lent.audio_out = &mut *block.audio_out;
        *steady_time += block.frames;
        let played = processor.process(lent, deadline, out);
        // The plugin was given the block, in time or late.
        if played.as_ref().map_or_else(
            |error| matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::Malformed),
            |_| true,
        ) {
            if std::mem::take(needs_rest) {
                pedals.clear();
            }
            // In their order: what is let up here is up from now on.
            self.kept.replay(|event| {
                pedals.push(&event.value);
                true
            });
        }
        let mut is_heard = false;
        if played.is_ok() {
            self.joint.follow(block.audio_out, *latency);
            is_heard = self.joint.is_in();
        } else {
            for out in &mut *block.audio_out {
                out.silence();
            }
            self.joint.leave(block.audio_out);
        }
        let heard = if is_heard { instance } else { 0 };
        self.slot.heard.store(heard, Ordering::Relaxed);
        self.has_run = true;
        // Nothing was given to the plugin: the events go with the next block.
        let was_not_given = played.as_ref().is_err_and(|error| {
            matches!(
                error.kind(),
                ErrorKind::Busy | ErrorKind::InvalidInput | ErrorKind::WrongThread
            )
        });
        if !was_not_given {
            self.kept.clear();
        }
        // The processor keeps nothing of a block it has run or refused.
        self.has_input = false;
        // A late one has what was pushed too.
        self.is_sent |= match &played {
            Ok(_) => true,
            Err(error) => error.kind() == ErrorKind::TimedOut,
        };
        match &played {
            Ok(_) => {
                if !processor.has_pending_values() {
                    *self.seen = self.raised;
                }
            }
            Err(error) => match error.kind() {
                // Late, and it will be played.
                ErrorKind::TimedOut
                // The plugin was given nothing, as while it still owes a late answer: it is not
                // at fault, and its notes go on.
                | ErrorKind::Busy
                | ErrorKind::InvalidInput
                | ErrorKind::WrongThread
                // No plugin is left to reset.
                | ErrorKind::Gone
                // Its answer could not be read; what it was given it has.
                | ErrorKind::Malformed => {}
                // It failed in the block, which may have played in part: nobody knows what it
                // has sounding.
                _ => {
                    processor.reset();
                    self.slot.begin_epochs();
                }
            },
        }
        if processor.has_news() {
            self.slot.notifier.notify();
        }
        played
    }
}
