use std::fmt;

use flush_denormals::with_no_denormals;
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_plugin_types::{ErrorKind, Event, InstanceId, ParamChange, ParamId, ParamModulation};
use tutti_rt_metrics::{Counter, CounterWriter};
use tutti_units::{Losses, Samples};

use crate::input::{BlockInput, PushError};
use crate::process::ProcessError;
use crate::{Output, Process};

/// What a format does on the audio thread for one activation: its half of [`Processor`], which keeps the rules on it
/// (no allocation, free, lock, wait or log).
pub(crate) trait ProcessorBinding<F: Float>: Send {
    /// Runs one block with the events and parameter changes of `input`, and writes what the plugin wrote to `out`.
    fn process(
        &mut self,
        block: Process<'_, '_, '_, F>,
        input: &mut BlockInput,
        out: &mut Output,
    ) -> Result<(), ProcessError>;

    /// Gives the plugin the waiting values with no audio, and writes what it wrote to `out`. What `input` has pushed
    /// for the next block is left alone.
    fn flush(&mut self, input: &mut BlockInput, out: &mut Output) -> Result<(), ProcessError>;

    /// Clears the plugin's audio state.
    fn reset(&mut self) -> Result<(), ProcessError>;

    /// The events the binding lost and the panics it caught, on the audio side.
    fn counts(&self) -> (Losses, u64);

    /// Whether the plugin's user has a gesture open on the parameter `id`.
    fn in_gesture(&self, id: ParamId) -> bool;
}

/// The audio-thread half of an activated plugin, for samples of type `F`.
///
/// [`Plugin::activate`](crate::Plugin::activate) makes it with its [`Controller`](crate::Controller). The width is the
/// type: a plugin that cannot take `F` is not activated for it.
///
/// [`process`](Self::process), [`flush`](Self::flush) and [`reset`](Self::reset) are the audio thread's: they never
/// allocate, free, lock or wait, and they run the plugin with denormals flushed to zero
/// ([`flush_denormals::with_no_denormals`]), whatever the caller's thread is set to, and put the caller's mode back.
/// They are refused on the thread that loaded the plugin.
///
/// The controller takes it back by value at [`deactivate`](crate::Controller::deactivate) and
/// [`close`](crate::Controller::close): a block cannot be running when the plugin is deactivated, because the only thing
/// that runs one is given up first.
///
/// It is `Send`, so it moves to the audio callback, and it holds nothing of the app's: drop it on a control thread,
/// after the audio callback has stopped.
pub struct Processor<F: Float> {
    binding: Box<dyn ProcessorBinding<F>>,
    /// Boxed so that a [`Processor`] moves and is handed back at a small size.
    input: Box<BlockInput>,
    instance: InstanceId,
    blocks_lost: CounterWriter<Losses>,
    blocks_lost_read: Counter<Losses>,
}

/// The counts of a [`Processor`], from [`Processor::counts`]: cumulative, never reset on read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProcessorCounts {
    /// Blocks [`Processor::process`] returned an error for.
    pub blocks_lost: Losses,
    /// Events and parameter points the plugin wrote that did not fit the activation's lists
    /// ([`Capacity`](tutti_plugin_types::Capacity)) or that the format does not allow.
    pub events_lost: Losses,
    /// Events pushed for the plugin that did not reach it: refused by
    /// [`Processor::push_event`], or pushed for a block that returned an error.
    pub events_dropped: Losses,
    /// Parameter changes and modulations pushed for the plugin that did not reach it: refused by
    /// [`Processor::push_param`] or [`Processor::push_modulation`], or pushed for a block that returned an error.
    pub params_dropped: Losses,
    /// Note-ons given to the plugin with the note table full
    /// ([`Capacity::notes`](tutti_plugin_types::Capacity::notes)): each went with no id of the layer's, and
    /// [`Processor::reset`] sends no note-off for it.
    pub notes_untracked: u64,
    /// Note-ons and note-offs given to a CLAP port that takes MIDI and no CLAP note events: each went as a MIDI
    /// message, which carries no note id.
    pub notes_as_midi: u64,
    /// Panics caught on the audio side and stopped: of the host's wake, when the plugin raised it from a block or a
    /// flush.
    pub panics: u64,
}

impl<F: Float> Processor<F> {
    pub(crate) fn new(
        binding: Box<dyn ProcessorBinding<F>>,
        input: BlockInput,
        instance: InstanceId,
    ) -> Processor<F> {
        let (blocks_lost, blocks_lost_read) = tutti_rt_metrics::counter::<Losses>();
        Processor {
            binding,
            input: Box::new(input),
            instance,
            blocks_lost,
            blocks_lost_read,
        }
    }

    /// The instance this processor was made for.
    pub(crate) fn instance(&self) -> InstanceId {
        self.instance
    }

    /// Gives the next block an event, `event.offset` frames into it.
    ///
    /// Events are pushed in offset order. What a port takes is its format's and its own:
    ///
    /// - [`Event::NoteOn`] and [`Event::NoteOff`]: any port of VST 3, and a CLAP port that takes CLAP note events. A
    ///   CLAP port that takes MIDI alone is given them as MIDI messages, with no id
    ///   ([`notes_as_midi`](ProcessorCounts::notes_as_midi)).
    /// - [`Event::NoteChoke`]: a CLAP port that takes CLAP note events. A CLAP port that takes MIDI alone and a VST 3
    ///   port refuse it ([`NotDelivered`](crate::PushErrorKind::NotDelivered)): no note-off stands in for it. The
    ///   layer forgets the notes it chokes, and a reset sends them no note-off.
    /// - [`Event::NoteExpression`]: any port of VST 3, and a CLAP port that takes CLAP note events. VST 3 is given
    ///   [`Expression::Pressure`](tutti_plugin_types::Expression::Pressure) as polyphonic key pressure.
    /// - [`Event::Midi`]: a CLAP port that takes MIDI, any message but a note. A VST 3 port takes polyphonic key
    ///   pressure as it is, and a control change, channel pressure or pitch bend that the plugin maps to a parameter on
    ///   that port and channel (`IMidiMapping`); the mapping is the one the plugin had when it was activated.
    /// - [`Event::SysEx`]: any port of VST 3, and a CLAP port that takes MIDI. The bytes are copied at the push and
    ///   given to the plugin as they are.
    ///
    /// A mapped message is not an event to the plugin: it is a change of its parameter at the event's offset, the value
    /// the message's over its range (`value / 127`, a pitch bend `value / 16383`). It is made whether or not the
    /// parameter is hidden or read-only. It takes a place among the block's parameter changes
    /// ([`Capacity::points`](tutti_plugin_types::Capacity::points)), not among its events, and is in offset order with
    /// the events pushed here. At one offset a change [`push_param`](Self::push_param) gave the same parameter wins.
    ///
    /// A note-on with no id gets one. A note-off with no id takes the id of the oldest sounding note on its port,
    /// channel and key, and so does a note expression with none. At one offset the plugin is given the parameter
    /// changes, then the parameter modulations, then the system exclusive messages, the channel messages that are for no
    /// one note, the note-offs of notes already sounding, the note-ons and chokes in the order pushed, the note
    /// expressions and key pressure, and then the other note-offs (those of notes starting at that offset).
    ///
    /// The next block takes what was pushed, whether or not it runs; a [`flush`](Self::flush) is not a block.
    ///
    /// Like [`process`](Self::process) it never allocates, frees, locks or waits.
    ///
    /// ```
    /// # use tutti_events::Timed;
    /// # use tutti_midi1::channel_voice::NoteNumber;
    /// # use tutti_plugin_host::{Processor, PushErrorKind};
    /// # use tutti_plugin_types::Event;
    /// # use tutti_units::{Samples, Velocity};
    /// fn strike(processor: &mut Processor<f32>, at: usize) {
    ///     let note = Event::NoteOn {
    ///         port: 0,
    ///         channel: 0,
    ///         key: NoteNumber::new(60).unwrap(),
    ///         velocity: Velocity::new(0.8).unwrap(),
    ///         id: None,
    ///     };
    ///     if let Err(refused) = processor.push_event(Timed::new(Samples::new(at), note)) {
    ///         // The event is the caller's again.
    ///         assert_ne!(refused.kind(), PushErrorKind::NoteAsMidi);
    ///         let _late = refused.into_inner();
    ///     }
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// A [`PushError`] giving the event back, counted in [`events_dropped`](ProcessorCounts::events_dropped); its
    /// [`kind`](PushError::kind) says whether the port, the channel, the offset, the order, the capacity or the event
    /// itself was at fault.
    pub fn push_event<'a>(
        &mut self,
        event: Timed<Event<'a>>,
    ) -> Result<(), PushError<Timed<Event<'a>>>> {
        self.input.push_event(event)
    }

    /// Gives the next block a parameter change: the parameter has the value from `change.offset` on, a step and not the
    /// end of a ramp. A ramp is the app's, pushed as several changes.
    ///
    /// Changes are pushed in offset order, apart from the events, the MIDI messages VST 3 maps to parameters among them;
    /// those share the changes' room, and at one offset a change pushed here for the same parameter wins. A value [`Controller::set`](crate::Controller::set)
    /// waits to deliver goes at offset 0 before them, so a change pushed at offset 0 for the same parameter wins; it
    /// takes the room the pushed changes leave, and waits for a later block or flush when there is none. A pushed
    /// change is not a set value: [`Controller::value`](crate::Controller::value) answers it only as far as the plugin
    /// reports it, which for a VST 3 plugin is from the next
    /// [`Controller::take_notices`](crate::Controller::take_notices) after the block, when its edit controller is told.
    ///
    /// A value [`Controller::set`](crate::Controller::set) waits to deliver also goes with a [`flush`](Self::flush),
    /// which leaves the pushed changes where they are.
    ///
    /// VST 3 reads a parameter's points as a line, so the layer also gives the value before the change one sample
    /// before it.
    ///
    /// Like [`process`](Self::process) it never allocates, frees, locks or waits.
    ///
    /// # Errors
    ///
    /// A [`PushError`] giving the change back, counted in [`params_dropped`](ProcessorCounts::params_dropped): the
    /// plugin has no such parameter or it is read-only, or the offset, the order or the capacity was at fault.
    pub fn push_param(
        &mut self,
        change: Timed<ParamChange>,
    ) -> Result<(), PushError<Timed<ParamChange>>> {
        self.input.push_param(change)
    }

    /// Gives the next block a parameter modulation: from `modulation.offset` on the plugin adds the amount to the
    /// parameter's value, until the next modulation of that parameter. An amount of 0 ends it.
    ///
    /// Only a parameter with [`ParamFlags::MODULATABLE`](tutti_plugin_types::ParamFlags::MODULATABLE) takes one, which
    /// [`Plugin::params`](crate::Plugin::params) and [`Controller::params`](crate::Controller::params) tell. A VST 3
    /// parameter never has it. A CLAP plugin is given a `CLAP_EVENT_PARAM_MOD` for every note, port, channel and key,
    /// with the plain amount `amount * (max - min)`.
    ///
    /// A modulation is no value: [`Controller::value`](crate::Controller::value), a saved state, the edits and the
    /// values waiting to be delivered know nothing of it. At one offset the plugin is given a parameter's value before
    /// its modulation.
    ///
    /// Modulations are pushed in offset order, apart from the changes and the events. They share the changes' room
    /// ([`Capacity::points`](tutti_plugin_types::Capacity::points)).
    ///
    /// The layer keeps no record of what stands and sends nothing again. A [`flush`](Self::flush) leaves the pushed
    /// modulations for the next block. A block that returns an error drops them, counted, an ending 0 among them. CLAP
    /// says of [`reset`](Self::reset) that parameter values remain, and says nothing of modulation; nor do its headers
    /// say whether one outlives a deactivation or a state restore. An app that needs a known modulation after any of
    /// these pushes it again.
    ///
    /// Like [`process`](Self::process) it never allocates, frees, locks or waits.
    ///
    /// # Errors
    ///
    /// A [`PushError`] giving the modulation back, counted in [`params_dropped`](ProcessorCounts::params_dropped): the
    /// plugin has no such parameter, it is not modulatable or it is read-only, or the offset, the order or the capacity
    /// was at fault.
    pub fn push_modulation(
        &mut self,
        modulation: Timed<ParamModulation>,
    ) -> Result<(), PushError<Timed<ParamModulation>>> {
        self.input.push_modulation(modulation)
    }

    /// Runs one block through the plugin, with what was pushed since the last one. The first block starts processing.
    /// `out` is left with the events and parameter points the plugin wrote in this block; after an error it has none.
    ///
    /// A block has at least one frame: an app with no audio to run gives the plugin its values with
    /// [`flush`](Self::flush).
    ///
    /// # Errors
    ///
    /// The caller writes silence to the outputs, and the block is counted
    /// ([`blocks_lost`](ProcessorCounts::blocks_lost)).
    ///
    /// - [`ErrorKind::Gone`](crate::ErrorKind::Gone): the activation has ended (the controller was dropped).
    /// - [`ErrorKind::MainThread`](crate::ErrorKind::MainThread): this is the plugin's own main thread.
    /// - [`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput): the block has no frames or is longer than the
    ///   largest block, has another number of views than the active ports, or a view that does not hold its port's
    ///   channels and the block's frames, a pushed event or change is at or past the block's frames, or the format
    ///   cannot carry a value of the [transport](Process::transport). The plugin is not called.
    /// - [`ErrorKind::Refused`](crate::ErrorKind::Refused): the plugin failed the block, or would not start processing.
    pub fn process(
        &mut self,
        block: Process<'_, '_, '_, F>,
        out: &mut Output,
    ) -> Result<(), ProcessError> {
        out.clear();
        let binding = &mut *self.binding;
        let input = &mut self.input;
        let result = with_no_denormals(move || {
            if block.frames == Samples::ZERO {
                // Neither format is to be given an empty block: CLAP activates for one frame or more, and VST 3's
                // flush is a call of its own, with no channels.
                return Err(ProcessError::new(
                    ErrorKind::InvalidInput,
                    "process: the block has no frames (`flush` gives values without one)",
                ));
            }
            input
                .begin(block.frames)
                .map_err(|reason| ProcessError::new(ErrorKind::InvalidInput, reason))?;
            binding.process(block, input, out)
        });
        self.input.end(result.is_ok());
        if result.is_err() {
            self.blocks_lost.add(Losses::refused(1));
        }
        result
    }

    /// Gives the plugin the values [`Controller::set`](crate::Controller::set) waits to deliver, with no audio, and
    /// takes what it writes: for an app that runs no blocks, when it has set a value or
    /// [`Notice::FlushRequested`](tutti_plugin_types::Notice::FlushRequested) asks. A call with nothing waiting still
    /// reaches the plugin, which may have changes of its own to write.
    ///
    /// The plugin is given as many values as one call has room for (the activation's
    /// [`Capacity::points`](tutti_plugin_types::Capacity::points), and for VST 3 128 parameters); the rest wait for the
    /// next flush or block. A value it took is not given again. What was [pushed](Self::push_event) stays for the next
    /// block, neither delivered nor dropped: a flush has no frames for an offset to mean anything in. The note-offs a
    /// [`reset`](Self::reset) owes stay owed.
    ///
    /// `out` is cleared and then holds what the plugin wrote, every item at offset 0: what a plugin writes at another
    /// offset is refused, and counted in [`events_lost`](ProcessorCounts::events_lost). Edits, gestures and, for VST 3,
    /// what the edit controller is to be told reach [`Controller::take_notices`](crate::Controller::take_notices) as
    /// after a block; take after a flush.
    ///
    /// - CLAP: `clap.params`' `flush`, which does not start processing. A plugin without that extension has no
    ///   parameters and is not called.
    /// - VST 3: a `process` of no samples and no channels, between `setProcessing(true)` and `setProcessing(false)`
    ///   when the plugin is not processing already.
    ///
    /// A plugin that ignores a flush is given its values by the next block.
    ///
    /// # Errors
    ///
    /// A flush is not a block: none of these is counted in [`blocks_lost`](ProcessorCounts::blocks_lost). Except for
    /// the last, the values still wait and `out` is empty.
    ///
    /// - [`ErrorKind::Gone`](crate::ErrorKind::Gone): the activation has ended (the controller was dropped).
    /// - [`ErrorKind::MainThread`](crate::ErrorKind::MainThread): this is the plugin's own main thread.
    /// - [`ErrorKind::Refused`](crate::ErrorKind::Refused): a VST 3 plugin failed the call or would not start
    ///   processing.
    /// - [`ErrorKind::Malformed`](crate::ErrorKind::Malformed): a CLAP plugin whose `clap.params` has no `flush`.
    /// - [`ErrorKind::Refused`](crate::ErrorKind::Refused), "flush: processing did not stop": a VST 3 plugin took the
    ///   values and would not stop again. They are delivered, `out` holds what it wrote, and it is left processing.
    pub fn flush(&mut self, out: &mut Output) -> Result<(), ProcessError> {
        out.clear();
        let binding = &mut *self.binding;
        let input = &mut *self.input;
        with_no_denormals(move || binding.flush(input, out))
    }

    /// Clears the plugin's audio state (its tails and delay lines): CLAP's `reset`; VST 3 stops processing and starts
    /// it again, when the plugin is processing. Every sounding note is stopped: the next block that runs begins with a
    /// note-off for each, at offset 0 and velocity 0. What was pushed for that block stays.
    ///
    /// # Errors
    ///
    /// Nothing was cleared. A refused reset is not a lost block and is not counted.
    ///
    /// - [`ErrorKind::Gone`](crate::ErrorKind::Gone): the activation has ended (the controller was dropped).
    /// - [`ErrorKind::MainThread`](crate::ErrorKind::MainThread): this is the plugin's own main thread.
    /// - [`ErrorKind::Refused`](crate::ErrorKind::Refused): a VST 3 plugin would not stop or start processing.
    pub fn reset(&mut self) -> Result<(), ProcessError> {
        let binding = &mut *self.binding;
        with_no_denormals(move || binding.reset())?;
        self.input.reset();
        Ok(())
    }

    /// Whether the plugin's user has a gesture open on the parameter `id` in the plugin's own window: `false` for an id
    /// the plugin did not declare. It is a level for the app to act on, and the layer drops and arbitrates nothing: a
    /// change pushed or a value set during a gesture is delivered. Wait-free.
    ///
    /// A CLAP gesture is known here as soon as the block or [`flush`](Self::flush) that holds it has run. A VST 3 one
    /// is the controller's, so it is as of the last [`Controller::take_notices`](crate::Controller::take_notices) (or
    /// [`set`](crate::Controller::set)), and a gesture that was open when an earlier activation ended is not told
    /// again.
    #[must_use]
    pub fn in_gesture(&self, id: ParamId) -> bool {
        self.binding.in_gesture(id)
    }

    /// The counts of this processor, readable on the thread that holds it.
    #[must_use]
    pub fn counts(&self) -> ProcessorCounts {
        let (events_lost, panics) = self.binding.counts();
        let (events_dropped, params_dropped, notes_untracked, notes_as_midi) = self.input.counts();
        ProcessorCounts {
            blocks_lost: self.blocks_lost_read.get(),
            events_lost,
            events_dropped,
            params_dropped,
            notes_untracked,
            notes_as_midi,
            panics,
        }
    }
}

impl<F: Float> fmt::Debug for Processor<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Processor")
            .field("instance", &self.instance)
            .field("width", &F::WIDTH)
            .finish_non_exhaustive()
    }
}
