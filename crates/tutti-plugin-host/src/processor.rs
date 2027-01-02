use std::any::Any;
use std::fmt;

use flush_denormals::with_no_denormals;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_plugin_types::turn_table::{Blocks, TurnTable};
use tutti_plugin_types::{
    Accepts, Capacity, ErrorKind, Event, InstanceId, Output, ParamChange, ParamId, ParamModulation,
    Process, ProcessStatus, ProcessorCounts,
};
use tutti_units::{Losses, Normalized, Samples, Tail};

use crate::ara;
use crate::input::BlockInput;
use crate::reports::ValueProgress;
use tutti_plugin_types::{ProcessError, PushError};

/// What a format does on the audio thread for one activation: its half of [`Processor`], which
/// keeps the rules on it (no allocation, free, lock, wait or log).
pub(crate) trait ProcessorBinding<F: Float>: Send {
    /// Runs one block with the events and parameter changes of `input`, and writes what the plugin
    /// wrote to `out`.
    fn process(
        &mut self,
        block: Process<'_, '_, '_, F>,
        input: &mut BlockInput,
        out: &mut Output,
    ) -> Result<Option<ProcessStatus>, ProcessError>;

    /// Takes `turn_table` as the table of what the parameters' values come from.
    fn share(&mut self, turn_table: &TurnTable);

    /// Gives the plugin the waiting values with no audio, and writes what it wrote to `out`. What
    /// `input` has pushed for the next block is left alone.
    fn flush(&mut self, input: &mut BlockInput, out: &mut Output) -> Result<(), ProcessError>;

    /// Gives a plugin that is about to be deactivated the waiting values, on its own thread, where
    /// a format reads its parameters as it is activated and has no flush for an inactive plugin.
    /// `plugin` is the controller's. The default does nothing: the values wait for the next
    /// activation.
    fn flush_at_deactivation(
        &mut self,
        _plugin: &mut dyn Any,
        _input: &mut BlockInput,
        _out: &mut Output,
    ) -> Result<(), ProcessError> {
        Ok(())
    }

    /// Clears the plugin's audio state.
    fn reset(&mut self) -> Result<(), ProcessError>;

    /// Records `value` for the parameter in `slot`, to be given to the plugin as a value the
    /// controller set is, and as a newer one than any the controller has set by now.
    fn set(&mut self, slot: usize, value: Normalized, turn: u64);

    /// Whether a recorded value has not been taken by the plugin yet.
    fn has_pending_values(&mut self) -> bool;

    /// The events the binding lost and the panics it caught, on the audio side.
    fn counts(&self) -> (Losses, u64);

    /// Whether the plugin's user has a gesture open on the parameter `id`.
    fn in_gesture(&self, id: ParamId) -> bool;

    /// Whether blocks and flushes since the last call wrote something the controller's next take
    /// reads.
    fn take_for_controller(&mut self) -> bool;

    /// Every value set that the plugin has not taken, in id order.
    fn untaken_values(&mut self) -> Vec<(ParamId, Normalized)>;

    /// The gestures that blocks and flushes changed since the last call, each with its number among
    /// the parameter's. A format whose gestures are the controller's has none.
    fn take_gestures(&mut self, _changed: &mut dyn FnMut(ParamId, u32, bool)) {}
}

/// The counts a [`Processor`] keeps, and what it shares with its controller to order the values of
/// the parameters.
struct CountsAndTurns {
    /// The counts kept here; the others are the binding's and the input's.
    counts: ProcessorCounts,
    /// What each parameter's value in the plugin comes from, which pushed changes advance.
    turn_table: TurnTable,
    /// What a load waits on.
    blocks: Arc<Blocks>,
    /// The turn of the next block's pushed changes, when a server's client drew it.
    pushed_at: Option<u64>,
    /// How far the app has asked this processor to get with its values.
    progress: Arc<ValueProgress>,
    /// The mark it has said it got to.
    told: u64,
    /// The plugin's tail as the controller last read it: see [`encode_tail`].
    tail: Arc<AtomicU64>,
}

/// A tail as one number: its frames, with the two that have no length above them all.
pub(crate) fn encode_tail(tail: Tail) -> u64 {
    match tail {
        Tail::None => 0,
        Tail::Finite(frames) => u64::try_from(frames.get()).unwrap_or(u64::MAX - 2),
        Tail::Unbounded => u64::MAX - 1,
        Tail::Unknown => u64::MAX,
    }
}

/// What a block of a plugin whose format says nothing answers: that of CLAP which its tail makes
/// true.
fn status_of_tail(tail: u64) -> ProcessStatus {
    match tail {
        // No end, or none known: to leave it out could cut what it has to say.
        t if t >= u64::MAX - 1 => ProcessStatus::Continue,
        _ => ProcessStatus::Tail,
    }
}

/// The audio-thread half of an active plugin.
///
/// Move it into your audio callback. For each block, push the notes and parameter changes, then
/// call [`process`](Self::process). You get a processor, together with its
/// [`Controller`](crate::Controller), from [`Plugin::activate`](crate::Plugin::activate).
///
/// Its methods are safe to call in an audio callback: they never allocate, lock or wait. What a
/// plugin does inside is its own; see [`reset`](Self::reset) for Audio Units.
///
/// When you are done, stop the callback and give the processor back to
/// [`Controller::deactivate`](crate::Controller::deactivate) or
/// [`Controller::close`](crate::Controller::close). If you drop it instead, do that outside the
/// audio callback.
///
/// # Examples
///
/// ```no_run
/// use tutti_plugin_host::{Output, Process, Processor};
/// use tutti_plugin_host::tutti_buffers::{ChannelCount, PlanesMut};
/// use tutti_plugin_host::tutti_units::Samples;
///
/// /// Fills one stereo output with audio from the plugin.
/// fn audio_callback(processor: &mut Processor<f32>, samples: &mut [f32], output: &mut Output) {
///     let frames = Samples::new(samples.len() / 2);
///     let stereo = PlanesMut::new(&mut *samples, ChannelCount::STEREO).unwrap();
///     let block = Process::new(frames);
///     if processor.process(block.audio_out(&mut [stereo]), output).is_err() {
///         // The plugin made no audio for this block: play silence.
///         samples.fill(0.0);
///     }
/// }
/// ```
///
/// # Details
///
/// [`process`](Self::process), [`flush`](Self::flush) and [`reset`](Self::reset) of a CLAP or VST 3
/// plugin fail on the thread that loaded it. They treat denormal numbers as zero while the plugin
/// runs, and restore your thread's setting afterwards.
pub struct Processor<F: Float> {
    binding: Box<dyn ProcessorBinding<F>>,
    /// Boxed so that a [`Processor`] moves and is handed back at a small size.
    input: Box<BlockInput>,
    instance: InstanceId,
    /// Boxed for the size, as `input`.
    counts_and_turns: Box<CountsAndTurns>,
}

impl<F: Float> Processor<F> {
    pub(crate) fn new(
        binding: Box<dyn ProcessorBinding<F>>,
        input: BlockInput,
        instance: InstanceId,
        turn_table: TurnTable,
        blocks: Arc<Blocks>,
        progress: Arc<ValueProgress>,
        tail: Arc<AtomicU64>,
    ) -> Processor<F> {
        Processor {
            counts_and_turns: Box::new(CountsAndTurns {
                counts: ProcessorCounts::default(),
                turn_table,
                blocks,
                pushed_at: None,
                progress,
                told: 0,
                tail,
            }),
            binding,
            input: Box::new(input),
            instance,
        }
    }

    /// Takes `turn_table` as the table, which a plugin server shares with its client. Only before
    /// the first block, and with [`Controller::share`](crate::Controller::share).
    #[doc(hidden)]
    pub fn share(&mut self, turn_table: &TurnTable) {
        self.binding.share(turn_table);
        self.counts_and_turns.turn_table = turn_table.clone();
    }

    /// A plugin server's client sent with a block the value of the act of `turn` for a parameter
    /// the plugin takes on its main thread alone. The server gives it there, from the same
    /// request the client sent before this block, so the block's answer leaves it pending no
    /// longer.
    #[doc(hidden)]
    pub fn mark_given_on_main_thread(&mut self, id: ParamId, turn: u64) {
        let params = &self.accepts().params;
        if let Ok(slot) = params.binary_search_by_key(&id, |p| p.id) {
            self.counts_and_turns.turn_table.advance(slot, turn);
        }
    }

    /// The next block's pushed changes are the act of `turn`, which a plugin server's client drew.
    #[doc(hidden)]
    pub fn pushed_at(&mut self, turn: u64) {
        self.counts_and_turns.pushed_at = Some(turn);
    }

    /// The instance this processor was made for.
    pub(crate) fn instance(&self) -> InstanceId {
        self.instance
    }

    /// Returns what the processor accepts of what is pushed to it, fixed for the activation.
    #[must_use]
    pub fn accepts(&self) -> &Accepts {
        self.input.accepts()
    }

    /// Sends a note or another event to the plugin with the next block.
    ///
    /// `event.offset` says when it happens, counted in samples from the start of the block. Push
    /// events in the order they happen.
    ///
    /// A note-on without an id is given one. A note-off or note expression without an id is for the
    /// oldest note still sounding with the same port, channel and key.
    ///
    /// # Errors
    ///
    /// The error holds the event, and its [`kind`](PushError::kind) says what was wrong: the port,
    /// the channel, the order, or an event the plugin does not accept, for example. A refused event
    /// is counted in [`input_events_lost`](ProcessorCounts::input_events_lost).
    ///
    /// # Examples
    ///
    /// Play middle C, 100 samples into the next block:
    ///
    /// ```no_run
    /// use tutti_plugin_host::Processor;
    /// use tutti_plugin_host::Timed;
    /// use tutti_plugin_host::tutti_midi1::channel_voice::NoteNumber;
    /// use tutti_plugin_host::Event;
    /// use tutti_plugin_host::tutti_units::{Samples, Velocity};
    ///
    /// fn play_middle_c(processor: &mut Processor<f32>) {
    ///     let note = Event::NoteOn {
    ///         port: 0,
    ///         channel: 0,
    ///         key: NoteNumber::new(60).unwrap(),
    ///         velocity: Velocity::new(0.8).unwrap(),
    ///         id: None,
    ///     };
    ///     if let Err(error) = processor.push_event(Timed::new(Samples::new(100), note)) {
    ///         // The plugin does not take this event. The note is still yours.
    ///         let _note = error.into_inner();
    ///     }
    /// }
    /// ```
    ///
    /// # What each plugin accepts
    ///
    /// | Event | CLAP | VST 3 | Audio Unit |
    /// |---|---|---|---|
    /// | [`NoteOn`](Event::NoteOn), [`NoteOff`](Event::NoteOff) | ports that take CLAP notes; as MIDI, without an id, ports that take only MIDI ([counted](ProcessorCounts::notes_as_midi)) | every event port | every event port, without an id |
    /// | [`NoteChoke`](Event::NoteChoke) | ports that take CLAP notes | no | no |
    /// | [`NoteExpression`](Event::NoteExpression) | ports that take CLAP notes | every event port; pressure is sent as polyphonic key pressure | every event port |
    /// | [`Midi`](Event::Midi) | ports that take MIDI, any message but notes | polyphonic key pressure; control change, channel pressure and pitch bend if the plugin has a parameter for them | every event port |
    /// | [`SysEx`](Event::SysEx) | ports that take MIDI | every event port | every event port |
    ///
    /// An Audio Unit is sent all of these as MIDI 2.0 messages. A bank select goes with the next
    /// program change. A data entry becomes a message with the RPN or NRPN that is selected and its
    /// value so far.
    ///
    /// These have no message, and are counted in
    /// [`input_events_lost`](ProcessorCounts::input_events_lost): a volume expression above 1, a
    /// data entry (controller 6) with no RPN or NRPN selected, and a velocity prefix (controller
    /// 88). The lower half of a data entry (controller 38) with none selected changes nothing and
    /// is not counted.
    ///
    /// VST 3 has no MIDI controllers. A plugin can instead name a parameter for each one
    /// (`IMidiMapping`), and the message then changes that parameter. It counts as a parameter
    /// change and not as an event, and changes even a hidden or read-only parameter.
    ///
    /// # Details
    ///
    /// - The next call to [`process`](Self::process) uses up what you pushed, even if it fails.
    ///   [`flush`](Self::flush) does not.
    /// - Events of one frame go in the order pushed, but a key struck again is released first, and
    ///   a note starts with the controllers of its frame unless a note-off or a choke lies
    ///   between: a note-off of a note that was sounding
    ///   already goes ahead of the note-ons of its key, and a MIDI message that is not for one
    ///   note, or a SysEx message, goes ahead of the note-ons pushed before it, as far as no
    ///   note-off, choke or other such message stands between. An expression or key pressure
    ///   pushed before the note-on it is for follows it. A channel mode message that ends notes
    ///   (controllers 120 and 123 to 127) stays where it was pushed, and nothing passes it.
    /// - A CLAP plugin gets the parameter changes and modulations of an offset before its events.
    ///   A VST 3 plugin has parameter changes, mapped MIDI controllers and pedals among them, apart
    ///   from its events, with no order between the two at one offset, and of two values of one
    ///   parameter at one offset the last alone.
    /// - If [`push_param`](Self::push_param) and a MIDI message change the same VST 3 parameter at
    ///   the same offset, `push_param` wins.
    /// - A choked note is forgotten: [`reset`](Self::reset) sends no note-off for it.
    /// - The bytes of a [`SysEx`](Event::SysEx) event are copied.
    pub fn push_event<'a>(
        &mut self,
        event: Timed<Event<'a>>,
    ) -> Result<(), PushError<Timed<Event<'a>>>> {
        self.input.push_event(event)
    }

    /// Changes a parameter at an exact point in the next block. Use it to play automation.
    ///
    /// `change.offset` says when, counted in samples from the start of the block. Push changes in
    /// the order they happen. The value jumps at that point; for a ramp, push several changes.
    ///
    /// For a change that needs no exact time, such as a knob your user turns, use
    /// [`Controller::set`](crate::Controller::set).
    ///
    /// # Errors
    ///
    /// The error holds the change, and its [`kind`](PushError::kind) says what was wrong: the
    /// plugin has no such parameter, it is read-only, it is one an Audio Unit changes outside the
    /// audio only, the offset is past the largest block, the change is out of order, or there is no
    /// room left. A refused change is counted in
    /// [`input_params_lost`](ProcessorCounts::input_params_lost).
    ///
    /// # Examples
    ///
    /// Fade a parameter out over one block, in four steps:
    ///
    /// ```no_run
    /// use tutti_plugin_host::Processor;
    /// use tutti_plugin_host::Timed;
    /// use tutti_plugin_host::tutti_units::Normalized;
    /// use tutti_plugin_host::{ParamChange, ParamId};
    /// use tutti_plugin_host::tutti_units::Samples;
    ///
    /// fn fade_out(processor: &mut Processor<f32>, volume: ParamId) {
    ///     for (offset, value) in [(0, 0.75), (128, 0.5), (256, 0.25), (384, 0.0)] {
    ///         let value = Normalized::new(value).unwrap();
    ///         let change = ParamChange { id: volume, value };
    ///         let _ = processor.push_param(Timed::new(Samples::new(offset), change));
    ///     }
    /// }
    /// ```
    ///
    /// # Details
    ///
    /// - A value from [`Controller::set`](crate::Controller::set) arrives at the start of the
    ///   block. If you also push a change at offset 0, the pushed one wins.
    /// - [`flush`](Self::flush) does not deliver pushed changes; they stay for the next block.
    /// - A change in a VST 3 plugin's window is ordered when the controller reads it, so it wins
    ///   over a value pushed between the change and that read.
    /// - [`Controller::value`](crate::Controller::value) returns a pushed value once the plugin
    ///   reports it. For a VST 3 plugin that is after the block and the next
    ///   [`Controller::take_notices`](crate::Controller::take_notices).
    /// - VST 3 draws a line between the points of a parameter. To keep the jump, it is also given
    ///   the old value one sample before the change.
    pub fn push_param(
        &mut self,
        change: Timed<ParamChange>,
    ) -> Result<(), PushError<Timed<ParamChange>>> {
        self.input.push_param(change)
    }

    /// Modulates a parameter from an exact point in the next block. The plugin adds the amount to
    /// the parameter's value, as an LFO does.
    ///
    /// The amount is a fraction of the parameter's range: 0.5 adds half of the range, and -0.25
    /// takes away a quarter of it.
    ///
    /// A modulation lasts until you push another one for the same parameter. Push an amount of 0 to
    /// end it. The parameter's own value does not change, so a modulation is not part of
    /// [`Controller::value`](crate::Controller::value) or of a saved state.
    ///
    /// Only parameters with [`ParamFlags::MODULATABLE`](crate::ParamFlags::MODULATABLE) can be
    /// modulated. VST 3 and Audio Unit parameters never can.
    ///
    /// # Errors
    ///
    /// The error holds the modulation, and its [`kind`](PushError::kind) says what was wrong: the
    /// plugin has no such parameter, it cannot be modulated, the offset is past the largest block,
    /// the modulation is out of order, or there is no room left. A refused modulation is counted in
    /// [`input_params_lost`](ProcessorCounts::input_params_lost).
    ///
    /// # Details
    ///
    /// - Modulations share their room with parameter changes
    ///   ([`Capacity::param_changes`](crate::Capacity::param_changes)). At the same offset, the
    ///   plugin gets the parameter's value first.
    /// - If a block fails, the modulations pushed for it are lost, including an amount of 0 that
    ///   would have ended one.
    /// - CLAP does not say whether a modulation survives a [`reset`](Self::reset), a deactivation
    ///   or a restored state. Push it again after any of these.
    /// - The modulation is for all notes, ports, channels and keys.
    pub fn push_modulation(
        &mut self,
        modulation: Timed<ParamModulation>,
    ) -> Result<(), PushError<Timed<ParamModulation>>> {
        self.input.push_modulation(modulation)
    }

    /// Forgets everything [pushed](Self::push_param) and not yet processed: events, parameter
    /// changes and modulations.
    ///
    /// Use it when you have pushed for a block that will not run. What you pushed would otherwise
    /// go with the next one, and then count as newer than what you have done since. A note-off
    /// forgotten here leaves its note sounding. Values you [set](Self::set_value) are not
    /// forgotten. Nothing is counted as lost.
    ///
    /// Like [`process`](Self::process) it never allocates, frees, locks or waits.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::Processor;
    ///
    /// fn skip_block(processor: &mut Processor<f32>) {
    ///     processor.clear_input();
    /// }
    /// ```
    pub fn clear_input(&mut self) {
        self.counts_and_turns.pushed_at = None;
        self.input.clear();
    }

    /// Sets a parameter to a value from the audio thread.
    ///
    /// The plugin is given the value at the start of the next block or [`flush`](Self::flush),
    /// before the changes you [pushed](Self::push_param), so that a change pushed for that block
    /// wins. A value the block has no room for, or that was set for a block that does not run,
    /// waits for a later one. [`has_pending_values`](Self::has_pending_values) says whether any
    /// still wait.
    ///
    /// The value is newer than every one [`Controller::set`](crate::Controller::set) or your user's
    /// edit in the plugin's window recorded before this call.
    ///
    /// Until the plugin takes it, only the processor has it: it is not in the
    /// [`State::pending`](crate::State::pending) of [`Controller::save`](crate::Controller::save),
    /// and [`Controller::value`](crate::Controller::value) does not answer it.
    /// [`Controller::deactivate`](crate::Controller::deactivate) returns it in
    /// [`Deactivated::pending`](crate::Deactivated::pending), unless it could give it to a VST 3
    /// plugin itself. A state or preset that loads replaces
    /// it, also one set while the load runs; a load that fails keeps it.
    ///
    /// Like [`process`](Self::process) it never allocates, frees, locks or waits.
    ///
    /// # Errors
    ///
    /// A [`PushError`] giving the change back, counted in
    /// [`input_params_lost`](ProcessorCounts::input_params_lost): the plugin has no such parameter,
    /// it is read-only, its declared range is empty, or it is one an Audio Unit changes outside the
    /// audio only.
    ///
    /// # Format details
    ///
    /// A VST 3 edit controller learns of the value at the next
    /// [`take_notices`](crate::Controller::take_notices) after the block. An Audio Unit's window is
    /// not told of it. For both,
    /// [`Controller::set_controller_value`](crate::Controller::set_controller_value) has the window
    /// show it at once.
    ///
    /// # Examples
    ///
    /// A knob of a hardware controller, read on the audio thread:
    ///
    /// ```no_run
    /// use tutti_plugin_host::tutti_units::Normalized;
    /// use tutti_plugin_host::{Controller, ParamChange, ParamId, Processor};
    ///
    /// /// On the audio thread.
    /// fn knob_turned(processor: &mut Processor<f32>, id: ParamId, value: Normalized) {
    ///     // A refused change is counted in `counts`.
    ///     let _ = processor.set_value(ParamChange { id, value });
    /// }
    ///
    /// /// On the main thread, with the same value, so that the plugin's window shows it.
    /// fn show(controller: &mut Controller, id: ParamId, value: Normalized) {
    ///     let _ = controller.set_controller_value(id, value);
    /// }
    /// ```
    pub fn set_value(&mut self, change: ParamChange) -> Result<(), PushError<ParamChange>> {
        let slot = self.input.settable_slot(change)?;
        self.binding
            .set(slot, change.value, self.counts_and_turns.turn_table.draw());
        Ok(())
    }

    /// [`set_value`](Self::set_value) as the act of `turn`, which a plugin server's client drew.
    #[doc(hidden)]
    pub fn set_value_at(
        &mut self,
        change: ParamChange,
        turn: u64,
    ) -> Result<(), PushError<ParamChange>> {
        let slot = self.input.settable_slot(change)?;
        self.binding.set(slot, change.value, turn);
        Ok(())
    }

    /// Every value set that the plugin has not taken, in id order.
    pub(crate) fn untaken_values(&mut self) -> Vec<(ParamId, Normalized)> {
        self.binding.untaken_values()
    }

    /// Returns whether a value set with [`set_value`](Self::set_value) or
    /// [`Controller::set`](crate::Controller::set) still waits for the plugin to take it. An Audio
    /// Unit takes a value of `Controller::set` at once; the value counts as waiting until a block
    /// has run with it.
    ///
    /// Use it when you have stopped sending blocks to a plugin that needs none: while this is
    /// `true`, send the next one. Like [`process`](Self::process) it never allocates, frees, locks
    /// or waits.
    #[must_use]
    pub fn has_pending_values(&mut self) -> bool {
        self.binding.has_pending_values()
    }

    /// Processes one block of audio.
    ///
    /// The plugin gets everything you pushed since the last block, reads the inputs in `block` and
    /// fills its outputs. Samples that it does not write are silent. The notes and parameter values
    /// that the plugin itself makes are in `out` afterwards.
    ///
    /// A block has at least one frame. If you have no audio to process, use [`flush`](Self::flush).
    ///
    /// The answer says whether the plugin needs more blocks: see [`ProcessStatus`].
    ///
    /// # Errors
    ///
    /// When this fails, fill your outputs with silence. `out` is empty, and the block is counted in
    /// [`blocks_lost`](ProcessorCounts::blocks_lost). Events and changes you pushed for the block
    /// are lost, but values from [`Controller::set`](crate::Controller::set) go with the next one.
    ///
    /// - [`InvalidInput`](crate::ErrorKind::InvalidInput): the block is empty or longer than the
    ///   largest block of the [`Setup`](crate::Setup), its buffers do not match the active ports,
    ///   an event is past the end of the block, or the plugin's format cannot express the
    ///   [transport](Process::transport). The plugin was not called.
    /// - [`Refused`](crate::ErrorKind::Refused): the plugin reported a failure.
    /// - [`Gone`](crate::ErrorKind::Gone): the controller was dropped, or the process an Audio Unit
    ///   runs in ended. You then also get
    ///   [`RestartReasons::RELOAD`](crate::RestartReasons::RELOAD).
    /// - [`WrongThread`](crate::ErrorKind::WrongThread): this is the thread that loaded the CLAP or
    ///   VST 3 plugin.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::{Output, Process, Processor};
    /// use tutti_plugin_host::tutti_buffers::{ChannelCount, PlanesMut};
    /// use tutti_plugin_host::tutti_units::Samples;
    ///
    /// # fn example(processor: &mut Processor<f32>, output: &mut Output) -> Result<(), Box<dyn std::error::Error>> {
    /// // 512 samples for the left channel, then 512 for the right.
    /// let mut samples = [0.0; 2 * 512];
    /// let stereo = PlanesMut::new(&mut samples, ChannelCount::STEREO)?;
    /// processor.process(Process::new(Samples::new(512)).audio_out(&mut [stereo]), output)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn process(
        &mut self,
        block: Process<'_, '_, '_, F>,
        out: &mut Output,
    ) -> Result<ProcessStatus, ProcessError> {
        out.clear();
        let running = self.counts_and_turns.blocks.enter();
        // Read before the block takes anything.
        let asked = self.counts_and_turns.progress.asked();
        // Drawn before the block takes anything, so that a value set from now on is the newer.
        let pushed_at = self.counts_and_turns.pushed_at.take();
        if !self.input.params.changes().is_empty() {
            let turn = pushed_at.unwrap_or_else(|| self.counts_and_turns.turn_table.draw());
            // A load asked since they were pushed, which did not wait for this block: a plugin
            // server's client pushed them before the server began it.
            if self.counts_and_turns.blocks.is_replaced(turn) {
                self.input.drop_replaced_changes();
            }
            self.input.params.turn = turn;
        }
        let binding = &mut *self.binding;
        let input = &mut self.input;
        let reads = &mut self.counts_and_turns.counts.ara_reads_refused;
        let tail = &self.counts_and_turns.tail;
        let result = in_plugin(reads, move || {
            if block.frames == Samples::ZERO {
                // No format is given an empty block: CLAP activates for one frame or more, and VST 3's flush is a call
                // of its own, with no channels.
                return Err(ProcessError::new(
                    ErrorKind::InvalidInput,
                    "process: the block has no frames (`flush` gives values without one)",
                ));
            }
            input
                .begin(block.frames)
                .map_err(|reason| ProcessError::new(ErrorKind::InvalidInput, reason))?;
            // The formats do not say what a plugin finds in its outputs, and some leave or read samples there.
            for output in &mut *block.audio_out {
                output.silence();
            }
            let status = binding.process(block, input, out)?;
            // Relaxed: one number that stands for itself.
            Ok(status.unwrap_or_else(|| status_of_tail(tail.load(Ordering::Relaxed))))
        });
        let is_given = !matches!(
            &result,
            Err(error) if matches!(error.kind(), ErrorKind::InvalidInput | ErrorKind::WrongThread)
        );
        self.input.end(result.is_ok(), is_given);
        drop(running);
        match result {
            Ok(_) => self.say_taken(asked),
            Err(_) => self.counts_and_turns.counts.blocks_lost += Losses::refused(1),
        }
        result
    }

    /// Says the plugin has every value up to `asked`, if nothing waits for it.
    fn say_taken(&mut self, asked: u64) {
        if asked > self.counts_and_turns.told && !self.binding.has_pending_values() {
            self.counts_and_turns.told = asked;
            self.counts_and_turns.progress.take_up_to(asked);
        }
    }

    /// Delivers parameter values to the plugin without processing audio.
    ///
    /// Call it when your app is not playing audio and you have [set](crate::Controller::set) a
    /// parameter, or when you get [`Notice::FlushRequested`](crate::Notice::FlushRequested).
    /// Afterwards call [`Controller::take_notices`](crate::Controller::take_notices), as you do
    /// after a block.
    ///
    /// `out` then holds what the plugin wrote, all at offset 0. Events and changes you pushed stay
    /// for the next block.
    ///
    /// # Errors
    ///
    /// The values are still waiting and `out` is empty, except in the last case.
    ///
    /// - [`Gone`](crate::ErrorKind::Gone): the controller was dropped.
    /// - [`WrongThread`](crate::ErrorKind::WrongThread): this is the thread that loaded the CLAP or
    ///   VST 3 plugin.
    /// - [`Malformed`](crate::ErrorKind::Malformed): the CLAP plugin has parameters but no way to
    ///   flush them.
    /// - [`Refused`](crate::ErrorKind::Refused): the VST 3 plugin reported a failure.
    /// - [`Refused`](crate::ErrorKind::Refused) with the message "flush: processing did not stop":
    ///   the values were delivered and `out` holds what the plugin wrote, but the VST 3 plugin did
    ///   not stop processing again.
    ///
    /// # Details
    ///
    /// - One flush delivers a limited number of values:
    ///   [`Capacity::param_changes`](crate::Capacity::param_changes), and at most 128 parameters
    ///   for VST 3. The rest go with the next flush or block.
    /// - The plugin is called even if no value is waiting, because it may have changes of its own
    ///   to report.
    /// - For CLAP this is `clap_plugin_params.flush`. A plugin without parameters is not called.
    ///   For VST 3 it is a `process` call with no samples.
    /// - An Audio Unit takes values only with a block: this does nothing and returns `Ok`, also
    ///   after the controller was dropped, and the values go with the next block.
    /// - A failed flush is not counted in [`blocks_lost`](ProcessorCounts::blocks_lost). What the
    ///   plugin writes at an offset other than 0 is dropped and counted in
    ///   [`output_lost`](ProcessorCounts::output_lost).
    /// - Note-offs that a [`reset`](Self::reset) still has to send wait for the next block.
    ///
    /// # Examples
    ///
    /// Deliver what was set while playback is stopped. An Audio Unit takes nothing with a flush:
    /// there [`has_pending_values`](Self::has_pending_values) stays `true` until a block has run.
    ///
    /// ```no_run
    /// use tutti_plugin_host::{Output, ProcessError, Processor};
    ///
    /// fn while_stopped(
    ///     processor: &mut Processor<f32>,
    ///     output: &mut Output,
    /// ) -> Result<(), ProcessError> {
    ///     if processor.has_pending_values() {
    ///         processor.flush(output)?;
    ///     }
    ///     Ok(())
    /// }
    /// ```
    pub fn flush(&mut self, out: &mut Output) -> Result<(), ProcessError> {
        out.clear();
        let running = self.counts_and_turns.blocks.enter();
        let asked = self.counts_and_turns.progress.asked();
        let binding = &mut *self.binding;
        let input = &mut *self.input;
        in_plugin(
            &mut self.counts_and_turns.counts.ara_reads_refused,
            move || binding.flush(input, out),
        )?;
        drop(running);
        self.say_taken(asked);
        Ok(())
    }

    /// One flush of what waits, if anything does, before the plugin is deactivated: see
    /// [`ProcessorBinding::flush_at_deactivation`]. A flush that fails or panics leaves the values
    /// waiting, as one of [`flush`](Self::flush) does.
    pub(crate) fn flush_at_deactivation(&mut self, plugin: &mut dyn Any) {
        if !self.binding.has_pending_values() {
            return;
        }
        // What the plugin writes has no block to arrive in; its parameters' values reach the controller all the same.
        let mut out = Output::new(&Capacity::default());
        let binding = &mut *self.binding;
        let input = &mut *self.input;
        let reads = &mut self.counts_and_turns.counts.ara_reads_refused;
        // The values of a refused one are `Deactivated::pending`'s.
        let _ = in_plugin(reads, move || {
            binding.flush_at_deactivation(plugin, input, &mut out)
        });
    }

    /// For a plugin slot, which keeps the events of a block the plugin is not given.
    #[doc(hidden)]
    pub fn keep_events(&mut self) {
        self.input.keep_events();
    }

    /// Ends every note that is sounding, without clearing the sound the plugin still has: the next
    /// block starts with a note-off for each, and lifts the sustain, sostenuto and soft pedals
    /// that you put down. Releases and tails go on.
    ///
    /// Use it when nobody knows any more which notes you had started, such as a part of your app
    /// that takes this processor over. [`reset`](Self::reset) does this and cuts the sound too.
    /// Events you already pushed for the next block are kept.
    ///
    /// # Format details
    ///
    /// A pedal is one you pushed as a MIDI controller (64, 66 or 67), which a VST 3 plugin has as
    /// the parameter it maps it to: that is set to 0. A pedal pressed in the plugin's own window,
    /// or a parameter you set yourself, is not known to be one and stays.
    pub fn end_notes(&mut self) {
        self.input.reset();
    }

    /// Asks the plugin to clear the sound it still has, such as reverb tails and delays.
    ///
    /// Use it when playback jumps to another place. The next block starts with a note-off for every
    /// note that was sounding, and lifts the pedals as [`end_notes`](Self::end_notes) does. Events
    /// you already pushed for that block are kept.
    ///
    /// # Errors
    ///
    /// Nothing was cleared.
    ///
    /// - [`Gone`](crate::ErrorKind::Gone): the controller was dropped.
    /// - [`WrongThread`](crate::ErrorKind::WrongThread): this is the thread that loaded the CLAP or
    ///   VST 3 plugin.
    /// - [`Refused`](crate::ErrorKind::Refused): the VST 3 plugin would not stop or start
    ///   processing.
    ///
    /// # Format details
    ///
    /// Apple does not say what an Audio Unit may do here, and one that runs in a process of its own
    /// is asked there: this can take longer than a block.
    pub fn reset(&mut self) -> Result<(), ProcessError> {
        let binding = &mut *self.binding;
        in_plugin(
            &mut self.counts_and_turns.counts.ara_reads_refused,
            move || binding.reset(),
        )?;
        self.input.reset();
        Ok(())
    }

    /// Returns whether your user is moving this parameter in the plugin's own window right now.
    ///
    /// Use it to pause automation while the user holds a knob. Nothing is paused for you: values
    /// you set or push are still delivered. It returns `false` if the plugin has no such parameter,
    /// once [`Editor::close`](crate::Editor::close) has ended the gesture, and once the controller
    /// is dropped.
    ///
    /// # Format details
    ///
    /// For a CLAP plugin the answer is as of the last block or [`flush`](Self::flush). For an Audio
    /// Unit it is as of the last [`Controller::take_notices`](crate::Controller::take_notices).
    ///
    /// For a VST 3 plugin it is as of the last
    /// [`Controller::take_notices`](crate::Controller::take_notices) or
    /// [`Controller::set`](crate::Controller::set), and it does not include a knob that your user
    /// already had hold of when the plugin was activated.
    ///
    /// See [`take_gestures`](Self::take_gestures) for an example.
    #[must_use]
    pub fn in_gesture(&self, id: ParamId) -> bool {
        self.binding.in_gesture(id)
    }

    /// Whether blocks and flushes since the last call left something that only
    /// [`Controller::take_notices`](crate::Controller::take_notices) passes on: an edit of a CLAP
    /// plugin's user, or a value a VST 3 edit controller is to be told. What a plugin raises itself
    /// runs the host's notify function instead. Like [`process`](Self::process) this never
    /// allocates, frees, locks or waits.
    pub fn take_for_controller(&mut self) -> bool {
        self.binding.take_for_controller()
    }

    /// Calls `changed` for each parameter whose gesture began or ended in a block or flush since
    /// the last call, with whether one is open now, as [`in_gesture`](Self::in_gesture) answers.
    ///
    /// A gesture is your user holding a knob in the plugin's window. Like
    /// [`process`](Self::process) this never allocates, frees, locks or waits.
    ///
    /// # Format details
    ///
    /// Only CLAP plugins report gestures through their blocks. A VST 3 plugin's or an Audio Unit's
    /// gestures are [`Notice::Edit`](crate::Notice::Edit)s from
    /// [`Controller::take_notices`](crate::Controller::take_notices), so this never calls `changed`
    /// for one.
    ///
    /// # Examples
    ///
    /// Pause the automation of a knob while your user is moving it:
    ///
    /// ```no_run
    /// use tutti_plugin_host::{ParamId, Processor};
    ///
    /// fn after_block(processor: &mut Processor<f32>, automated: ParamId, play: &mut bool) {
    ///     processor.take_gestures(|id, is_open| {
    ///         if id == automated {
    ///             *play = !is_open;
    ///         }
    ///     });
    ///     // Or ask, at any time between blocks.
    ///     if processor.in_gesture(automated) {
    ///         *play = false;
    ///     }
    /// }
    /// ```
    pub fn take_gestures(&mut self, mut changed: impl FnMut(ParamId, bool)) {
        self.binding
            .take_gestures(&mut |id, _, is_open| changed(id, is_open));
    }

    /// [`take_gestures`](Self::take_gestures), with the number of each gesture among its
    /// parameter's, which a plugin server tells its client.
    #[doc(hidden)]
    pub fn take_numbered_gestures(&mut self, mut changed: impl FnMut(ParamId, u32, bool)) {
        self.binding.take_gestures(&mut changed);
    }

    /// Returns how many blocks, events and values were lost or refused so far.
    #[must_use]
    pub fn counts(&self) -> ProcessorCounts {
        let (output_lost, panics) = self.binding.counts();
        let input = self.input.counts();
        let mut counts = self.counts_and_turns.counts;
        counts.output_lost = output_lost;
        counts.input_events_lost = input.events_lost;
        counts.input_params_lost = input.params_lost;
        counts.notes_untracked = input.untracked_notes;
        counts.notes_as_midi = input.notes_as_midi;
        counts.panics = panics;
        counts
    }
}

/// Runs `call`, which enters the plugin, with denormals flushed to zero, and adds the ARA reads
/// refused in it to `reads`: it is all this thread does meanwhile, so they are the plugin's.
fn in_plugin<R>(reads: &mut u64, call: impl FnOnce() -> R) -> R {
    let before = ara::thread_realtime_reads();
    let answer = with_no_denormals(call);
    *reads += ara::thread_realtime_reads() - before;
    answer
}

impl<F: Float> fmt::Debug for Processor<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Processor")
            .field("instance", &self.instance)
            .field("width", &F::WIDTH)
            .finish_non_exhaustive()
    }
}
