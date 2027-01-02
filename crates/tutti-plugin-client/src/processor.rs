//! The audio thread's half of an activated plugin: a block goes to the server with
//! [`Processor::send`] and comes back with [`Processor::recv_deadline`]. Nothing here allocates,
//! locks or touches the channel.

use std::fmt;
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tutti_buffers::{Float, PlanesMut};
use tutti_events::Timed;
use tutti_ipc_exchange::{RecvReplyTimeoutError, Requester, SendError, Seq, TryRecvReplyError};
use tutti_plugin_types::{
    Accepts, Capacity, ErrorKind, Event, InstanceId, OutEvent, Output, ParamChange, ParamId,
    ParamModulation, Process, ProcessError, ProcessStatus, ProcessorCounts, PushError,
};
use tutti_units::{Losses, Samples, Tail};

use crate::gestures::Gestures;
use tutti_plugin_types::ValueMark;

use crate::reports::ReportQueue;
use crate::values::UnsentValues;
use input::BlockInput;
use tutti_plugin_wire::block::{self, Get, Head, Header, Put, Shape};

/// Takes the gestures of an answer.
fn gestures(get: &mut Get<'_>, into: &Gestures) -> Option<()> {
    for _ in 0..get.count()? {
        let (id, number, open) = block::get_gesture(get)?;
        into.hear(id, number, open);
    }
    Some(())
}

/// A request that is out.
struct PendingBlock {
    seq: Seq,
    flush: bool,
    frames: usize,
    /// A wait for it ran out: nothing takes its audio any more.
    is_past_deadline: bool,
    /// It asked the plugin to reset.
    reset: bool,
    /// The turn of the changes pushed with it, or 0.
    pushed_at: u64,
}

/// What late answers wrote, for the next [`Output`].
struct LateOutput {
    /// Their events and values, all at offset 0, in the room of one block's.
    out: Output,
    /// How many of the events in `out`, from the first, are from before a reset: what they started
    /// is over.
    events_before_reset: usize,
    /// What `out` had lost when it was last passed on.
    lost: Losses,
}

/// What was lost or refused, on this side and in the server.
#[derive(Default)]
struct BlockCounts {
    /// What this side lost or refused.
    client: ProcessorCounts,
    /// The server's counts, as its last answer had them.
    server: ProcessorCounts,
    /// The output the server had lost in all, as its last answer had it.
    server_output_losses: Losses,
}

impl BlockCounts {
    /// Takes the counts of an answer; returns the output the server has lost since the one before.
    fn answered(&mut self, server: ProcessorCounts, output_lost: Losses) -> Losses {
        self.server = server;
        let lost = output_lost.saturating_sub(self.server_output_losses);
        self.server_output_losses = output_lost;
        lost
    }

    fn total(&self) -> ProcessorCounts {
        let mut total = self.server;
        total.blocks_lost += self.client.blocks_lost;
        total.input_events_lost += self.client.input_events_lost;
        total.input_params_lost += self.client.input_params_lost;
        total
    }
}

/// The audio-thread half of an active plugin in a [`Server`](crate::Server).
///
/// A block takes two calls: [`send`](Self::send) gives the plugin its input, and
/// [`recv_deadline`](Self::recv_deadline) waits for the audio. If you run several plugins, send to
/// all of them first and then wait for each, and they work at the same time.
///
/// Its methods are safe to call in an audio callback: they never allocate or lock, and only
/// `recv_deadline` waits.
///
/// # Examples
///
/// ```
/// use std::time::Instant;
///
/// use tutti_plugin_client::tutti_buffers::PlanesMut;
/// use tutti_plugin_client::{Output, Process, Processor};
///
/// fn play_block(
///     processor: &mut Processor<f32>,
///     block: Process<'_, '_, '_, f32>,
///     audio: &mut [PlanesMut<'_, f32>],
///     output: &mut Output,
///     deadline: Instant,
/// ) {
///     let result = processor
///         .send(block)
///         .and_then(|()| processor.recv_deadline(deadline, audio, output));
///     if let Err(error) = result {
///         // Fill `audio` with silence.
///         let _ = error;
///     }
/// }
/// ```
///
/// Run one plugin into another. To let both work at the same time, the second one gets the audio
/// the first made one block earlier:
///
/// ```
/// use std::time::Instant;
///
/// use tutti_plugin_client::tutti_buffers::{Planes, PlanesMut};
/// use tutti_plugin_client::{Output, Process, Processor};
/// use tutti_plugin_client::ProcessError;
///
/// fn play_chain<'a>(
///     first: &mut Processor<f32>,
///     second: &mut Processor<f32>,
///     block: Process<'_, '_, '_, f32>,
///     between: &'a mut [PlanesMut<'a, f32>],
///     audio: &mut [PlanesMut<'_, f32>],
///     output: &mut Output,
///     deadline: Instant,
/// ) -> Result<(), ProcessError> {
///     let frames = block.frames;
///     first.send(block)?;
///     // `between` still holds what the first plugin made last time.
///     let previous = [Planes::from(between[0].reborrow())];
///     second.send(Process::new(frames).audio_in(&previous))?;
///
///     first.recv_deadline(deadline, between, output)?;
///     second.recv_deadline(deadline, audio, output)?;
///     Ok(())
/// }
/// ```
pub struct Processor<F: Float> {
    instance: InstanceId,
    exchange: Requester,
    /// Set by the controller's drop.
    has_ended: Arc<AtomicBool>,
    /// Dropped with the processor: what tells the connection the exchange is no longer used.
    _alive: Arc<()>,
    shape: Shape,
    request: Box<[u8]>,
    reply: Box<[u8]>,
    /// What was pushed for the next block.
    input: BlockInput,
    values: UnsentValues,
    /// Whether the plugin has taken every value the server was sent, as its last answer had it.
    is_every_value_taken: bool,
    gestures: Arc<Gestures>,
    /// The mark the server answered with, of the last answer read that had one.
    mark: u64,
    /// Where the tail the server reports is.
    reports: Arc<ReportQueue>,
    reset: bool,
    /// It asked for its notes to be ended.
    end_notes: bool,
    /// Whoever pushes keeps the events of a block that is not sent, and pushes them again.
    keeps_events: bool,
    /// A block failed after its deadline, and nobody has been told.
    has_failed_late: bool,
    pending_block: Option<PendingBlock>,
    late_output: LateOutput,
    counts: BlockCounts,
    width: PhantomData<fn(F) -> F>,
}

impl<F: Float> Processor<F> {
    /// A processor over `exchange`, whose slots are `shape`'s.
    #[allow(
        clippy::too_many_arguments,
        reason = "each is one of the processor's parts"
    )]
    pub(crate) fn new(
        instance: InstanceId,
        exchange: Requester,
        shape: Shape,
        values: UnsentValues,
        accepts: Accepts,
        gestures: Arc<Gestures>,
        has_ended: Arc<AtomicBool>,
        alive: Arc<()>,
        reports: Arc<ReportQueue>,
    ) -> Processor<F> {
        Processor {
            instance,
            exchange,
            has_ended,
            _alive: alive,
            request: vec![0; shape.request_len()].into_boxed_slice(),
            reply: vec![0; shape.reply_len()].into_boxed_slice(),
            input: BlockInput::new(&shape, accepts),
            values,
            is_every_value_taken: true,
            gestures,
            mark: 0,
            reports,
            reset: false,
            end_notes: false,
            keeps_events: false,
            has_failed_late: false,
            pending_block: None,
            late_output: LateOutput {
                out: Output::new(&late_output_capacity(&shape)),
                events_before_reset: 0,
                lost: Losses::ZERO,
            },
            counts: BlockCounts::default(),
            shape,
            width: PhantomData,
        }
    }

    pub(crate) fn instance(&self) -> InstanceId {
        self.instance
    }

    /// Takes a late answer that has arrived, for the values it says were applied: the last thing
    /// before the processor is given up.
    pub(crate) fn end(mut self) {
        let _ = self.read_late_answer(Call::Process);
    }

    /// Returns how far what you have given the plugin had got with the last
    /// [block](Self::send) or [flush](Self::flush) whose answer you have
    /// [received](Self::recv_deadline): the plugin had every value given up to this mark.
    ///
    /// What that block edits or reports was made by a plugin that had them. A VST 3 value is not
    /// among them until the plugin's controller has taken it: see
    /// [`Controller::set`](crate::Controller::set).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use tutti_plugin_client::{ValueMark, Processor};
    /// # fn example(processor: &Processor<f32>, given: ValueMark) {
    /// let is_sent = processor.value_mark().is_some_and(|sent| sent >= given);
    /// # }
    /// ```
    #[must_use]
    pub fn value_mark(&self) -> Option<ValueMark> {
        (self.mark > 0).then_some(ValueMark::new(self.mark))
    }

    /// Returns the plugin's tail as the server last reported it, without waiting for a block. An
    /// audio thread can call it.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use tutti_plugin_client::Processor;
    /// # use tutti_plugin_client::tutti_units::Tail;
    /// # fn example(processor: &Processor<f32>) {
    /// if processor.tail() == Tail::None {
    ///     println!("it stops at once");
    /// }
    /// # }
    /// ```
    #[must_use]
    pub fn tail(&self) -> Tail {
        self.reports.tail()
    }

    /// Returns what the processor accepts of what is pushed to it, fixed for the activation.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_client::Processor;
    ///
    /// fn event_inputs(processor: &Processor<f32>) -> usize {
    ///     processor.accepts().event_inputs.len()
    /// }
    /// ```
    #[must_use]
    pub fn accepts(&self) -> &Accepts {
        self.input.accepts()
    }

    /// Sends a note or another event to the plugin with the next block.
    ///
    /// `event.offset` says when it happens, counted in samples from the start of the block. Push
    /// events in the order they happen.
    ///
    /// # Errors
    ///
    /// The error holds the event, and its [`kind`](PushError::kind) says what was wrong: there was
    /// no room for it, it is out of order, its offset is past the largest block, or the plugin does
    /// not accept it.
    ///
    /// A MIDI message to a VST 3 plugin can also be refused later, if it changes no parameter, and
    /// so can a message an Audio Unit is not sent: the server finds that out, and counts it in
    /// [`ProcessorCounts::input_events_lost`].
    pub fn push_event<'a>(
        &mut self,
        event: Timed<Event<'a>>,
    ) -> Result<(), PushError<Timed<Event<'a>>>> {
        self.input.push_event(&self.shape, &event).map_err(|kind| {
            self.counts.client.input_events_lost += Losses::refused(1);
            PushError::new(kind, event)
        })
    }

    /// Changes a parameter at an exact point in the next block. Use it to play automation.
    ///
    /// `change.offset` says when, counted in samples from the start of the block. Push changes in
    /// the order they happen.
    ///
    /// # Errors
    ///
    /// The error holds the change, and its [`kind`](PushError::kind) says what was wrong: there was
    /// no room for it, it is out of order, its offset is past the largest block, or the plugin has
    /// no such parameter or does not let it change.
    pub fn push_param(
        &mut self,
        change: Timed<ParamChange>,
    ) -> Result<(), PushError<Timed<ParamChange>>> {
        self.input.push_param(&self.shape, &change).map_err(|kind| {
            self.counts.client.input_params_lost += Losses::refused(1);
            PushError::new(kind, change)
        })
    }

    /// Modulates a parameter from an exact point in the next block. The plugin adds the amount to
    /// the parameter's value, as an LFO does.
    ///
    /// The amount is a fraction of the parameter's range: 0.5 adds half of the range.
    ///
    /// A modulation lasts until you push another one for the same parameter. Push an amount of 0 to
    /// end it. Push it again after a block that failed, a [`reset`](Self::reset), a restored state
    /// or a new activation, because it may be gone.
    ///
    /// Only parameters with [`ParamFlags::MODULATABLE`](crate::ParamFlags::MODULATABLE) can be
    /// modulated. VST 3 and Audio Unit parameters never can.
    ///
    /// # Errors
    ///
    /// The error holds the modulation, and its [`kind`](PushError::kind) says what was wrong, as
    /// for [`push_param`](Self::push_param), or that the parameter cannot be modulated.
    pub fn push_modulation(
        &mut self,
        modulation: Timed<ParamModulation>,
    ) -> Result<(), PushError<Timed<ParamModulation>>> {
        self.input
            .push_modulation(&self.shape, &modulation)
            .map_err(|kind| {
                self.counts.client.input_params_lost += Losses::refused(1);
                PushError::new(kind, modulation)
            })
    }

    /// Forgets everything [pushed](Self::push_param) and not yet sent: events, parameter changes
    /// and modulations.
    ///
    /// Use it when you have pushed for a block that you will not [send](Self::send). What you
    /// pushed would otherwise go with the next one, and then count as newer than what you have
    /// done since. A note-off forgotten here leaves its note sounding. Nothing is counted as lost.
    ///
    /// Like [`send`](Self::send) it never allocates, frees, locks or waits.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_client::Processor;
    ///
    /// fn skip_block(processor: &mut Processor<f32>) {
    ///     processor.clear_input();
    /// }
    /// ```
    pub fn clear_input(&mut self) {
        self.input.clear();
    }

    /// Ends every note that is sounding, without clearing the sound the plugin still has: the next
    /// block starts with a note-off for each, and lifts the sustain, sostenuto and soft pedals
    /// that you put down. Releases and tails go on.
    ///
    /// Use it when nobody knows any more which notes you had started, such as a part of your app
    /// that takes this processor over. [`reset`](Self::reset) does this and cuts the sound too.
    pub fn end_notes(&mut self) {
        self.end_notes = true;
    }

    /// For a plugin slot, which keeps the events of a block that is not sent.
    #[doc(hidden)]
    pub fn keep_events(&mut self) {
        self.keeps_events = true;
    }

    /// For a plugin slot: takes the answer of a late block if it has arrived, and returns whether
    /// a block failed late since the last call.
    #[doc(hidden)]
    pub fn take_late_failure(&mut self) -> bool {
        if self
            .pending_block
            .as_ref()
            .is_some_and(|p| p.is_past_deadline)
        {
            let _ = self.read_late_answer(Call::Process);
        }
        std::mem::take(&mut self.has_failed_late)
    }

    /// Asks the plugin to clear the sound it still has, such as reverb tails and delays, before its
    /// next block. All notes get a note-off.
    ///
    /// Use it when playback jumps to another place, or after a failed [`send`](Self::send), which
    /// may have lost note-offs. If the plugin refuses, the next block or flush fails with a message
    /// that starts with `reset: `.
    ///
    /// The notes that the plugin itself had started are over too, and it sends no note-offs for
    /// them: end them where you sent them. A note that a late block started before the reset does
    /// not reach you after it.
    pub fn reset(&mut self) {
        self.reset = true;
    }

    /// Sends a block to the plugin. It does not wait for the audio: call
    /// [`recv_deadline`](Self::recv_deadline) for that.
    ///
    /// The plugin also gets what you pushed since the last block and the values you set on the
    /// controller. Put the input audio in [`Process::audio_in`]. Leave [`Process::audio_out`]
    /// empty, because the outputs go to `recv_deadline`.
    ///
    /// # Errors
    ///
    /// Nothing was sent. Everything you pushed for the block is lost, and the block is counted in
    /// [`blocks_lost`](ProcessorCounts::blocks_lost). Values you set go with the next block
    /// instead.
    ///
    /// - [`ErrorKind::Busy`]: the plugin has not finished the last block, or you have not called
    ///   `recv_deadline` for it.
    /// - [`ErrorKind::InvalidInput`]: the block is empty or too long, its inputs do not match the
    ///   active ports, or it has outputs.
    /// - [`ErrorKind::Gone`]: the server has ended, or the controller was dropped or deactivated.
    ///
    /// See [`Processor`]'s [examples](Processor#examples).
    pub fn send(&mut self, block: Process<'_, '_, '_, F>) -> Result<(), ProcessError> {
        let sent = self.check_ready(Call::Process).and_then(|()| {
            self.check_block(&block)?;
            let header = Header {
                flush: false,
                reset: self.reset,
                end_notes: self.end_notes,
                // Checked to be no longer than the largest block.
                frames: u32::try_from(block.frames.get()).unwrap_or(u32::MAX),
                pushed_at: 0,
                mark: 0,
                steady_time: block.steady_time,
                transport: block.transport,
            };
            self.send_request(header, block.audio_in)
        });
        if let Err(error) = &sent {
            self.count_refused_block(error.kind());
        }
        self.keeps_events = false;
        self.input.clear();
        sent
    }

    /// Sends parameter values to the plugin without processing audio.
    ///
    /// Use it when your app is not playing audio and you have set a parameter. Then call
    /// [`recv_deadline`](Self::recv_deadline) with no outputs. Events and changes you pushed stay
    /// for the next block.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Busy`]: the plugin has not finished the last block, or you have not called
    ///   `recv_deadline` for it.
    /// - [`ErrorKind::Gone`]: the server has ended, or the controller was dropped or deactivated.
    ///
    /// [`recv_deadline`](Self::recv_deadline) of an [offline](crate::ProcessMode::Offline) flush
    /// fails with [`ErrorKind::TimedOut`] as that of a block does, when the plugin has not taken a
    /// value you set before it.
    pub fn flush(&mut self) -> Result<(), ProcessError> {
        self.check_ready(Call::Flush)?;
        let header = Header {
            flush: true,
            reset: self.reset,
            end_notes: self.end_notes,
            frames: 0,
            pushed_at: 0,
            mark: 0,
            steady_time: None,
            transport: None,
        };
        self.send_request(header, &[])
    }

    /// Sets how long [`recv_deadline`](Self::recv_deadline) keeps checking for the block before it
    /// sleeps. The default is zero: it sleeps at once, and the system wakes it when the block is
    /// there.
    ///
    /// Waking a sleeping thread takes a few microseconds. A plugin that is done within `dur` saves
    /// you that time, and the price is a busy core while you wait: up to `dur` for each call. It
    /// never goes on past the deadline.
    ///
    /// Use it when your blocks are very short and your plugins are quick, with a `dur` of 5 to 20
    /// microseconds. Leave it at zero on a machine with few cores: while your thread checks, the
    /// server may need the core it runs on.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use tutti_plugin_client::Processor;
    ///
    /// fn wait_awake(processors: &mut [Processor<f32>]) {
    ///     for processor in processors {
    ///         processor.set_spin(Duration::from_micros(10));
    ///     }
    /// }
    /// ```
    pub fn set_spin(&mut self, dur: Duration) {
        self.exchange.set_spin(dur);
    }

    /// Waits for the block or flush you sent last, until `deadline` at most.
    ///
    /// For a block, this returns what the plugin says about needing more blocks: see
    /// [`ProcessStatus`]. For a flush, it returns `None`, because a flush has no such answer.
    ///
    /// `audio` is filled with the plugin's audio, one buffer per active output port. The notes and
    /// parameter values the plugin itself makes are in `out` afterwards. If `deadline` has passed
    /// already, this takes a block that has arrived.
    ///
    /// # Errors
    ///
    /// When this fails, fill your outputs with silence. The block is counted in
    /// [`blocks_lost`](ProcessorCounts::blocks_lost), except where this says that you can call it
    /// again.
    ///
    /// - [`ErrorKind::TimedOut`]: the plugin was not done in time. You cannot wait for this block
    ///   again: its audio is dropped with its [`ProcessStatus`]. Its events, SysEx messages
    ///   included, and parameter values come with a later block, at offset 0 and before that
    ///   block's own. What late blocks made has the room of one block
    ///   ([`Capacity::out_events`](crate::Capacity::out_events) and the like); the rest is counted
    ///   in [`Output::losses`]. Until the plugin is done, [`send`](Self::send) fails with
    ///   [`ErrorKind::Busy`]. If it then fails the block, you get no error for it: the plugin is
    ///   [reset](Self::reset) before its next block, and all notes get a note-off.
    ///
    ///   An [offline](crate::ProcessMode::Offline) block or flush also fails with this kind when
    ///   the plugin has not taken a value you set before it, after 5 seconds of waiting. Give a
    ///   deadline with room for that wait and the plugin's own time; the server's
    ///   [limit on a block](crate::Timeouts::with_block) does not count it. It ran without that
    ///   value: stop the render, or send blocks until
    ///   [`Report::ValuesTaken`](crate::Report::ValuesTaken) says the plugin has it. Its events
    ///   are in `out`, and you can send the next block at once.
    /// - [`ErrorKind::Gone`]: the server has ended. This does not wait for the deadline.
    /// - [`ErrorKind::InvalidInput`]: you have sent nothing, or `audio` does not match the block.
    ///   In the second case you can call this again.
    /// - Any other kind: the plugin failed, as it would in your own process.
    pub fn recv_deadline(
        &mut self,
        deadline: Instant,
        audio: &mut [PlanesMut<'_, F>],
        out: &mut Output,
    ) -> Result<Option<ProcessStatus>, ProcessError> {
        out.clear();
        let Some(pending_block) = self
            .pending_block
            .as_ref()
            .filter(|pending_block| !pending_block.is_past_deadline)
        else {
            return Err(ProcessError::new(
                ErrorKind::InvalidInput,
                "recv: no answer is owed",
            ));
        };
        let (seq, flush, frames) = (pending_block.seq, pending_block.flush, pending_block.frames);
        let pushed_at = pending_block.pushed_at;
        let call = if flush { Call::Flush } else { Call::Process };
        if !flush
            && !has_port_shape(
                audio.iter().map(|v| v.as_planes()),
                &self.shape.outputs,
                frames,
            )
        {
            return Err(ProcessError::new(
                ErrorKind::InvalidInput,
                "recv: the outputs are not one view per active output port, each of the block's frames",
            ));
        }
        let len = match self.exchange.recv_deadline(seq, deadline, &mut self.reply) {
            Ok(len) => len,
            Err(RecvReplyTimeoutError::Timeout) => {
                if let Some(pending_block) = &mut self.pending_block {
                    pending_block.is_past_deadline = true;
                }
                self.count_lost_block(flush, Losses::late(1));
                return Err(ProcessError::new(
                    ErrorKind::TimedOut,
                    call.timeout_reason(),
                ));
            }
            Err(RecvReplyTimeoutError::Disconnected) => {
                self.pending_block = None;
                self.count_lost_block(flush, Losses::lost(1));
                return Err(call.gone_error());
            }
            Err(_) => {
                self.pending_block = None;
                self.count_lost_block(flush, Losses::lost(1));
                return Err(ProcessError::new(
                    ErrorKind::Malformed,
                    "recv: the answer was passed over",
                ));
            }
        };
        self.take_pending_block();
        // What late answers wrote is older than this one.
        let late_output = &mut self.late_output;
        for (nth, event) in late_output.out.events().enumerate() {
            let is_superseded = nth < late_output.events_before_reset
                && matches!(event.value, OutEvent::NoteOn { .. });
            if !is_superseded {
                out.push_event(event);
            }
        }
        late_output.events_before_reset = 0;
        for change in late_output.out.params() {
            out.push_param(*change);
        }
        out.add_lost(late_output.out.losses().saturating_sub(late_output.lost));
        late_output.lost = late_output.out.losses();
        late_output.out.clear();
        let Some((failure, status, rest)) = self.read_reply(len, Some(out)) else {
            return Err(self.unreadable_answer(flush));
        };
        // The server has counted this one.
        if let Some(failure) = failure {
            // An offline block without a value set before it: the plugin's controller was late.
            if failure.kind() == ErrorKind::TimedOut {
                self.count_lost_block(flush, Losses::late(1));
            }
            self.values.take_back_pushed(pushed_at);
            return Err(failure);
        }
        if flush {
            return Ok(None);
        }
        // A block that did not fail has a status and its audio.
        match status.filter(|_| block::get_audio(rest, audio, frames).is_some()) {
            Some(status) => Ok(Some(status)),
            None => Err(self.unreadable_answer(flush)),
        }
    }

    /// Plays a block: [`send`](Self::send) and [`recv_deadline`](Self::recv_deadline) in one,
    /// for a thread that has nothing to do in between.
    ///
    /// Put the input audio in [`Process::audio_in`] and one view per active output port in
    /// [`Process::audio_out`]. The views are checked before anything is sent, so a block that is
    /// refused leaves nothing to wait for and the next one can be a good one. With the two calls
    /// apart, a block whose views `recv_deadline` refuses still waits for you.
    ///
    /// # Errors
    ///
    /// Those of the two calls. [`ErrorKind::InvalidInput`] also when `audio_out` does not match
    /// the block and the active ports; nothing was sent then, what you pushed is lost and the
    /// block is counted, as for a block `send` refuses.
    pub fn process_deadline(
        &mut self,
        block: Process<'_, '_, '_, F>,
        deadline: Instant,
        out: &mut Output,
    ) -> Result<ProcessStatus, ProcessError> {
        out.clear();
        let Process {
            frames,
            steady_time,
            transport,
            audio_in,
            audio_out,
            ..
        } = block;
        let views = audio_out.iter().map(|view| view.as_planes());
        if !has_port_shape(views, &self.shape.outputs, frames.get()) {
            self.count_refused_block(ErrorKind::InvalidInput);
            self.keeps_events = false;
            self.input.clear();
            return Err(ProcessError::new(
                ErrorKind::InvalidInput,
                "process: the outputs are not one view per active output port, each of the block's frames",
            ));
        }
        let mut sent = Process::new(frames);
        sent.steady_time = steady_time;
        sent.transport = transport;
        sent.audio_in = audio_in;
        self.send(sent)?;
        self.recv_deadline(deadline, audio_out, out)?
            .ok_or_else(|| ProcessError::new(ErrorKind::Malformed, "the answer has no status"))
    }

    /// Counts a block that is not sent, with what was pushed for it.
    fn count_refused_block(&mut self, kind: ErrorKind) {
        self.counts.client.blocks_lost += Losses::refused(1);
        // Events that are pushed again are not lost.
        let is_kept = self.keeps_events
            && matches!(
                kind,
                ErrorKind::Busy | ErrorKind::InvalidInput | ErrorKind::WrongThread
            );
        if !is_kept {
            self.counts.client.input_events_lost += lost(self.input.events());
        }
        self.counts.client.input_params_lost += lost(self.input.param_values());
    }

    /// Counts a block that has no answer; a flush is no block.
    fn count_lost_block(&mut self, flush: bool, lost: Losses) {
        if !flush {
            self.counts.client.blocks_lost += lost;
        }
    }

    /// The error of an answer that cannot be read, which is counted.
    fn unreadable_answer(&mut self, flush: bool) -> ProcessError {
        self.count_lost_block(flush, Losses::lost(1));
        ProcessError::new(ErrorKind::Malformed, "recv: an answer that cannot be read")
    }

    /// Returns whether your user is moving this parameter in the plugin's own window right now.
    ///
    /// Use it to pause automation while the user holds a knob. It is `false` after the plugin was
    /// deactivated or its server ended.
    ///
    /// For a CLAP plugin the answer is as of the last block or flush you received. For a VST 3
    /// plugin or an Audio Unit it is as of the last message from the server.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_client::{ParamId, Processor};
    ///
    /// fn may_automate(processor: &Processor<f32>, id: ParamId) -> bool {
    ///     !processor.in_gesture(id)
    /// }
    /// ```
    #[must_use]
    pub fn in_gesture(&self, id: ParamId) -> bool {
        !self.has_ended.load(Ordering::Acquire) && self.gestures.get(id)
    }

    /// Returns whether a value set with [`Controller::set`](crate::Controller::set) still waits for
    /// the plugin to take it.
    ///
    /// Use it when you have stopped sending blocks to a plugin that needs none: while this is
    /// `true`, send the next one. Like [`send`](Self::send) it never allocates, frees, locks or
    /// waits. It is `false` after the plugin was deactivated or its server ended.
    #[must_use]
    pub fn has_pending_values(&mut self) -> bool {
        self.values.collect_written();
        !self.has_ended.load(Ordering::Acquire)
            && (!self.is_every_value_taken
                || self.values.has_unsent()
                || self.values.has_values_with_controller()
                || self.values.has_server_values())
    }

    /// Returns how many blocks, events and values were lost or refused so far, here and in the
    /// server.
    #[must_use]
    pub fn counts(&self) -> ProcessorCounts {
        self.counts.total()
    }

    /// Whether a request can be sent: takes the late answer that is in the way.
    fn check_ready(&mut self, call: Call) -> Result<(), ProcessError> {
        if self.has_ended.load(Ordering::Acquire) {
            return Err(call.gone_error());
        }
        match &self.pending_block {
            None => Ok(()),
            // A slot reads it when it begins a block, where what follows from it can still be
            // said: one that arrives between that and here waits for the next block.
            Some(pending_block) if pending_block.is_past_deadline && !self.keeps_events => {
                self.read_late_answer(call)
            }
            Some(_) => Err(call.busy_error()),
        }
    }

    /// Forgets the request whose answer is here, Every event kept so
    /// far is from before it.
    fn take_pending_block(&mut self) {
        let Some(pending_block) = self.pending_block.take() else {
            return;
        };
        if pending_block.reset {
            self.late_output.events_before_reset = self.late_output.out.events().count();
        }
    }

    /// Takes the answer of a request that was given up, if it has arrived: its audio is dropped,
    /// its events and parameter values are kept for the next [`Output`].
    fn read_late_answer(&mut self, call: Call) -> Result<(), ProcessError> {
        let Some(pending_block) = &self.pending_block else {
            return Ok(());
        };
        let len = match self.exchange.try_recv(pending_block.seq, &mut self.reply) {
            Ok(len) => len,
            Err(TryRecvReplyError::Empty) => return Err(call.busy_error()),
            Err(TryRecvReplyError::Disconnected) => return Err(call.gone_error()),
            Err(_) => {
                self.pending_block = None;
                return Ok(());
            }
        };
        let pushed_at = pending_block.pushed_at;
        self.take_pending_block();
        // One that cannot be read says nothing.
        if let Some((Some(error), ..)) = self.read_reply(len, None) {
            self.values.take_back_pushed(pushed_at);
            // The block may have played in part, so nobody knows what sounds: as a caller resets
            // after a failure in time, the plugin is reset before its next block.
            // An offline block that did not get the values in time played without them: it is
            // late, and the plugin has not failed.
            if !matches!(
                error.kind(),
                ErrorKind::InvalidInput | ErrorKind::Busy | ErrorKind::TimedOut
            ) {
                self.reset = true;
                self.has_failed_late = true;
            }
        }
        Ok(())
    }

    /// Reads the answer of `len` bytes, its events and parameter
    /// values go into `out`, or, with `None`, are kept for the next one. Returns what failed and
    /// the bytes of the audio; `None` for an answer that cannot be read.
    #[allow(
        clippy::type_complexity,
        reason = "the three parts of a reply its two callers take apart at once"
    )]
    fn read_reply(
        &mut self,
        len: usize,
        mut out: Option<&mut Output>,
    ) -> Option<(Option<ProcessError>, Option<ProcessStatus>, &[u8])> {
        let mut get = Get::new(&self.reply[..len.min(self.reply.len())]);
        let head = Head::get(&mut get)?;
        let late_output = &mut self.late_output;
        for _ in 0..get.count()? {
            let event = block::get_out_event(&mut get)?;
            match &mut out {
                Some(out) => out.push_event(event),
                None => late_output
                    .out
                    .push_event(Timed::new(Samples::ZERO, event.value)),
            }
        }
        for _ in 0..get.count()? {
            let change = block::get_point(&mut get)?;
            match &mut out {
                Some(out) => out.push_param(change),
                None => late_output
                    .out
                    .push_param(Timed::new(Samples::ZERO, change.value)),
            }
        }
        gestures(&mut get, &self.gestures)?;
        let lost = self.counts.answered(head.counts, head.lost);
        match out {
            Some(out) => out.add_lost(lost),
            None => late_output.out.add_lost(lost),
        }
        self.mark = self.mark.max(head.mark);
        self.is_every_value_taken = head.settled;
        if self.is_every_value_taken {
            self.values.confirm_server_values();
        }
        Some((head.failure, head.status, get.rest()))
    }

    /// Whether the block is one the activation takes.
    fn check_block(&self, block: &Process<'_, '_, '_, F>) -> Result<(), ProcessError> {
        let invalid = |reason| Err(ProcessError::new(ErrorKind::InvalidInput, reason));
        let frames = block.frames.get();
        if frames == 0 {
            invalid("process: the block has no frames (`flush` gives values without one)")
        } else if frames > self.shape.max_block {
            invalid("process: the block is longer than the activation's largest block")
        } else if !block.audio_out.is_empty() {
            invalid("send: the outputs are given to `recv_deadline`")
        } else if !has_port_shape(block.audio_in.iter().copied(), &self.shape.inputs, frames) {
            invalid(
                "process: the block does not have one view per active input port, each of the block's frames",
            )
        } else {
            Ok(())
        }
    }

    /// Writes the request and sends it. The pushed lists go with a block alone.
    fn send_request(
        &mut self,
        mut header: Header,
        inputs: &[tutti_buffers::Planes<'_, F>],
    ) -> Result<(), ProcessError> {
        self.values.collect_written();
        // Drawn before the values are sent, so that one set from now on is the newer.
        if !header.flush && self.input.has_changes() {
            header.pushed_at = self.values.draw();
            for (id, value) in self.input.changed_params() {
                self.values.mark_pushed(id, value, header.pushed_at);
            }
        }
        let values = self.values.sendable_count(self.shape.param_changes);
        header.mark = self.values.mark_of_request(values);
        let mut put = Put::new(&mut self.request);
        header.put(&mut put);
        put.count(values);
        for (id, value, turn) in self.values.first_unsent(values) {
            block::put_value(&mut put, id, value, turn);
        }
        if header.flush {
            for _ in 0..3 {
                put.count(0);
            }
        } else {
            self.input.put(&mut put);
            let frames = usize::try_from(header.frames).unwrap_or(usize::MAX);
            block::put_audio(&mut put, inputs, frames);
        }
        let Some(len) = put.written() else {
            self.values.take_back_pushed(header.pushed_at);
            return Err(ProcessError::new(
                ErrorKind::InvalidInput,
                "send: the block does not fit the activation's slots",
            ));
        };
        let call = if header.flush {
            Call::Flush
        } else {
            Call::Process
        };
        let seq = match self.exchange.send(&self.request[..len]) {
            Ok(seq) => seq,
            Err(SendError::Disconnected) => {
                self.values.take_back_pushed(header.pushed_at);
                return Err(call.gone_error());
            }
            Err(_) => {
                self.values.take_back_pushed(header.pushed_at);
                return Err(ProcessError::new(
                    ErrorKind::InvalidInput,
                    "send: the block does not fit the activation's slots",
                ));
            }
        };
        let reset = std::mem::take(&mut self.reset);
        self.end_notes = false;
        self.values.mark_sent(values);
        self.is_every_value_taken &= values == 0;
        self.pending_block = Some(PendingBlock {
            seq,
            flush: header.flush,
            frames: usize::try_from(header.frames).unwrap_or(usize::MAX),
            is_past_deadline: false,
            reset,
            pushed_at: header.pushed_at,
        });
        Ok(())
    }
}

/// The room for what late answers wrote: one block's.
fn late_output_capacity(shape: &Shape) -> Capacity {
    let room = |n: usize| {
        u32::try_from(n)
            .ok()
            .and_then(NonZeroU32::new)
            .unwrap_or(NonZeroU32::MIN)
    };
    Capacity {
        out_events: room(shape.out_events),
        out_sysex_bytes: room(shape.out_sysex_bytes),
        out_param_changes: room(shape.out_param_changes),
        ..Capacity::default()
    }
}

/// Whether `views` are one per port of `ports`, each with its port's channels and at least `frames`
/// frames.
fn has_port_shape<'a, F: Float>(
    views: impl ExactSizeIterator<Item = tutti_buffers::Planes<'a, F>>,
    ports: &[usize],
    frames: usize,
) -> bool {
    views.len() == ports.len()
        && views.zip(ports).all(|(view, &channels)| {
            view.channels().count() == channels && view.frames().get() == frames
        })
}

fn lost(n: usize) -> Losses {
    Losses::refused(u64::try_from(n).unwrap_or(u64::MAX))
}

/// What a request is, for an error's reason to start with, as the in-process host's do.
#[derive(Clone, Copy)]
enum Call {
    Process,
    Flush,
}

impl Call {
    fn busy_error(self) -> ProcessError {
        let reason = match self {
            Call::Process => "process: an answer is owed",
            Call::Flush => "flush: an answer is owed",
        };
        ProcessError::new(ErrorKind::Busy, reason)
    }

    fn gone_error(self) -> ProcessError {
        let reason = match self {
            Call::Process => "process: the activation or its server has ended",
            Call::Flush => "flush: the activation or its server has ended",
        };
        ProcessError::new(ErrorKind::Gone, reason)
    }

    fn timeout_reason(self) -> &'static str {
        match self {
            Call::Process => "process: no answer by the deadline",
            Call::Flush => "flush: no answer by the deadline",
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

mod input;
#[cfg(test)]
mod tests;
