//! The audio thread's half of an activated plugin: a block goes to the server with [`Processor::send`] and comes back
//! with [`Processor::recv_deadline`]. Nothing here allocates, locks or touches the channel.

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
    Accepts, Capacity, ErrorKind, Event, InstanceId, MAX_SYSEX_BYTES, Output, ParamChange, ParamId,
    ParamModulation, Process, ProcessError, ProcessStatus, ProcessorCounts, PushError,
    PushErrorKind, check_place,
};
use tutti_rt_seqlock::Generation;
use tutti_units::{Losses, Samples};

use crate::gestures::Gestures;
use crate::values::Waiting;
use tutti_plugin_wire::block::{self, Get, Head, Header, Put, Shape};

/// One list of pushed items, already as a request has it.
struct List {
    bytes: Box<[u8]>,
    len: usize,
    count: usize,
    /// The offset of the last item taken.
    last: Option<Samples>,
}

impl List {
    fn new(room: usize) -> List {
        List {
            bytes: vec![0; room].into_boxed_slice(),
            len: 0,
            count: 0,
            last: None,
        }
    }

    /// Appends what `write` writes; false when it does not fit or writes nothing a request carries.
    fn append(&mut self, offset: Samples, write: impl FnOnce(&mut Put<'_>) -> bool) -> bool {
        let mut put = Put::at(&mut self.bytes, self.len);
        let known = write(&mut put);
        match put.written() {
            Some(len) if known => {
                self.len = len;
                self.count += 1;
                self.last = Some(offset);
                true
            }
            _ => false,
        }
    }

    fn put(&self, put: &mut Put<'_>) {
        put.count(self.count);
        put.bytes(&self.bytes[..self.len]);
    }

    fn clear(&mut self) {
        (self.len, self.count, self.last) = (0, 0, None);
    }
}

/// Takes the gestures of an answer.
fn gestures(get: &mut Get<'_>, into: &Gestures) -> Option<()> {
    for _ in 0..get.count()? {
        let (id, open) = block::get_gesture(get)?;
        into.set(id, open);
    }
    Some(())
}

/// A request that is out.
struct Owed {
    seq: Seq,
    flush: bool,
    frames: usize,
    /// A wait for it ran out: nothing takes its audio any more.
    missed: bool,
    /// What is applied if the server says the plugin has taken every value.
    values: Option<Generation>,
}

/// What late answers wrote, for the next [`Output`].
struct Late {
    /// Their events and values, all at offset 0, in the room of one block's.
    out: Output,
    /// What `out` had lost when it was last passed on.
    lost: Losses,
}

/// The audio-thread half of an active plugin in a [`Server`](crate::Server).
///
/// A block takes two calls: [`send`](Self::send) gives the plugin its input, and [`recv_deadline`](Self::recv_deadline)
/// waits for the audio. If you run several plugins, send to all of them first and then wait for each, and they work at
/// the same time.
///
/// Its methods are safe to call in an audio callback: they never allocate or lock, and only `recv_deadline` waits.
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
/// Run one plugin into another. To let both work at the same time, the second one gets the audio the first made one
/// block earlier:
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
    ended: Arc<AtomicBool>,
    /// Dropped with the processor: what tells the connection the exchange is no longer used.
    _alive: Arc<()>,
    shape: Shape,
    accepts: Accepts,
    /// Which parameters the pushed changes are of, by place in `accepts`, and how many they are.
    changed: Box<[bool]>,
    changed_len: usize,
    request: Box<[u8]>,
    reply: Box<[u8]>,
    events: List,
    sysex: usize,
    param_changes: List,
    modulations: List,
    values: Waiting,
    gestures: Arc<Gestures>,
    reset: bool,
    owed: Option<Owed>,
    late: Late,
    /// The server's counts, as its last answer had them.
    server: ProcessorCounts,
    server_lost: Losses,
    blocks_lost: Losses,
    input_events_dropped: Losses,
    input_params_dropped: Losses,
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
        values: Waiting,
        accepts: Accepts,
        gestures: Arc<Gestures>,
        ended: Arc<AtomicBool>,
        alive: Arc<()>,
    ) -> Processor<F> {
        // The exchange was made of these lengths, so they fit memory.
        let events = shape.events.saturating_mul(24) + MAX_SYSEX_BYTES;
        let param_changes = shape.param_changes.saturating_mul(16);
        Processor {
            instance,
            exchange,
            ended,
            _alive: alive,
            request: vec![0; shape.request_len()].into_boxed_slice(),
            reply: vec![0; shape.reply_len()].into_boxed_slice(),
            events: List::new(events),
            sysex: 0,
            param_changes: List::new(param_changes),
            modulations: List::new(param_changes),
            values,
            gestures,
            reset: false,
            owed: None,
            late: Late {
                out: Output::new(&late_capacity(&shape)),
                lost: Losses::ZERO,
            },
            server: ProcessorCounts::default(),
            server_lost: Losses::ZERO,
            blocks_lost: Losses::ZERO,
            input_events_dropped: Losses::ZERO,
            input_params_dropped: Losses::ZERO,
            shape,
            changed: vec![false; accepts.params.len()].into_boxed_slice(),
            changed_len: 0,
            accepts,
            width: PhantomData,
        }
    }

    pub(crate) fn instance(&self) -> InstanceId {
        self.instance
    }

    /// Takes a late answer that has arrived, for the values it says were applied: the last thing before the processor
    /// is given up.
    pub(crate) fn end(mut self) {
        let _ = self.take_late(Call::Process);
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
        &self.accepts
    }

    /// Sends a note or another event to the plugin with the next block.
    ///
    /// `event.offset` says when it happens, counted in samples from the start of the block. Push events in the order
    /// they happen.
    ///
    /// # Errors
    ///
    /// The error holds the event, and its [`kind`](PushError::kind) says what was wrong: there was no room for it, it
    /// is out of order, its offset is past the largest block, or the plugin does not accept it.
    ///
    /// A MIDI message to a VST 3 plugin can also be refused later, if it changes no parameter: the server finds that
    /// out, and counts it in [`ProcessorCounts::input_events_dropped`].
    pub fn push_event<'a>(
        &mut self,
        event: Timed<Event<'a>>,
    ) -> Result<(), PushError<Timed<Event<'a>>>> {
        let bytes = match event.value {
            Event::SysEx { data, .. } => data.len(),
            _ => 0,
        };
        let room = self.events.count < self.shape.events && bytes <= MAX_SYSEX_BYTES - self.sysex;
        let taken = self
            .accepts
            .check_event(&event.value)
            .and_then(|()| check_place(event.offset, self.events.last, self.shape.max_block, room))
            .and_then(|()| {
                let offset = u32::try_from(event.offset.get()).unwrap_or(u32::MAX);
                let write = |put: &mut Put<'_>| block::put_event(put, offset, &event.value);
                let appended = self.events.append(event.offset, write);
                appended.then_some(()).ok_or(PushErrorKind::Full)
            });
        match taken {
            Ok(()) => {
                self.sysex += bytes;
                Ok(())
            }
            Err(kind) => {
                self.input_events_dropped += Losses::refused(1);
                Err(PushError::new(kind, event))
            }
        }
    }

    /// Changes a parameter at an exact point in the next block. Use it to play automation.
    ///
    /// `change.offset` says when, counted in samples from the start of the block. Push changes in the order they
    /// happen.
    ///
    /// # Errors
    ///
    /// The error holds the change, and its [`kind`](PushError::kind) says what was wrong: there was no room for it, it
    /// is out of order, its offset is past the largest block, or the plugin has no such parameter or does not let it
    /// change.
    pub fn push_param(
        &mut self,
        change: Timed<ParamChange>,
    ) -> Result<(), PushError<Timed<ParamChange>>> {
        let taken = self
            .accepts
            .check_change(change.value.id)
            .and_then(|param| {
                let room = self.param_changes.count + self.modulations.count
                    < self.shape.param_changes
                    && (self.changed[param] || self.changed_len < self.accepts.most_params_changed);
                check_place(
                    change.offset,
                    self.param_changes.last,
                    self.shape.max_block,
                    room,
                )?;
                let write = |put: &mut Put<'_>| {
                    block::put_point(put, change.offset, change.value);
                    true
                };
                if !self.param_changes.append(change.offset, write) {
                    return Err(PushErrorKind::Full);
                }
                if !self.changed[param] {
                    self.changed[param] = true;
                    self.changed_len += 1;
                }
                Ok(())
            });
        taken.map_err(|kind| {
            self.input_params_dropped += Losses::refused(1);
            PushError::new(kind, change)
        })
    }

    /// Modulates a parameter from an exact point in the next block. The plugin adds the amount to the parameter's
    /// value, as an LFO does.
    ///
    /// The amount is a fraction of the parameter's range: 0.5 adds half of the range.
    ///
    /// A modulation lasts until you push another one for the same parameter. Push an amount of 0 to end it. Push it
    /// again after a block that failed, a [`reset`](Self::reset), a restored state or a new activation, because it may
    /// be gone.
    ///
    /// Only parameters with [`ParamFlags::MODULATABLE`](crate::ParamFlags::MODULATABLE) can be modulated.
    /// VST 3 parameters never can.
    ///
    /// # Errors
    ///
    /// The error holds the modulation, and its [`kind`](PushError::kind) says what was wrong, as for
    /// [`push_param`](Self::push_param), or that the parameter cannot be modulated.
    pub fn push_modulation(
        &mut self,
        modulation: Timed<ParamModulation>,
    ) -> Result<(), PushError<Timed<ParamModulation>>> {
        let room = self.param_changes.count + self.modulations.count < self.shape.param_changes;
        let taken = self
            .accepts
            .check_modulation(modulation.value.id)
            .and_then(|_| {
                let last = self.modulations.last;
                check_place(modulation.offset, last, self.shape.max_block, room)
            })
            .and_then(|()| {
                let write = |put: &mut Put<'_>| {
                    block::put_modulation(put, modulation.offset, modulation.value);
                    true
                };
                let appended = self.modulations.append(modulation.offset, write);
                appended.then_some(()).ok_or(PushErrorKind::Full)
            });
        taken.map_err(|kind| {
            self.input_params_dropped += Losses::refused(1);
            PushError::new(kind, modulation)
        })
    }

    /// Asks the plugin to clear the sound it still has, such as reverb tails and delays, before its next block. All
    /// notes get a note-off.
    ///
    /// Use it when playback jumps to another place, or after a failed [`send`](Self::send), which may have lost
    /// note-offs. If the plugin refuses, the next block or flush fails with a message that starts with `reset: `.
    pub fn reset(&mut self) {
        self.reset = true;
    }

    /// Sends a block to the plugin. It does not wait for the audio: call [`recv_deadline`](Self::recv_deadline) for
    /// that.
    ///
    /// The plugin also gets what you pushed since the last block and the values you set on the controller. Put the
    /// input audio in [`Process::audio_in`]. Leave [`Process::audio_out`] empty, because the outputs go to
    /// `recv_deadline`.
    ///
    /// # Errors
    ///
    /// Nothing was sent. Everything you pushed for the block is lost, and the block is counted in
    /// [`blocks_lost`](ProcessorCounts::blocks_lost). Values you set go with the next block instead.
    ///
    /// - [`ErrorKind::Busy`]: the plugin has not finished the last block, or you have not called `recv_deadline` for
    ///   it.
    /// - [`ErrorKind::InvalidInput`]: the block is empty or too long, its inputs do not match the active ports, or it
    ///   has outputs.
    /// - [`ErrorKind::Gone`]: the server has ended, or the controller was dropped or deactivated.
    pub fn send(&mut self, block: Process<'_, '_, '_, F>) -> Result<(), ProcessError> {
        let sent = self.ready(Call::Process).and_then(|()| {
            self.check(&block)?;
            let header = Header {
                flush: false,
                reset: self.reset,
                // Checked to be no longer than the largest block.
                frames: u32::try_from(block.frames.get()).unwrap_or(u32::MAX),
                restores: 0,
                steady_time: block.steady_time,
                transport: block.transport,
            };
            self.request(header, block.audio_in)
        });
        if sent.is_err() {
            self.blocks_lost += Losses::refused(1);
            self.input_events_dropped += lost(self.events.count);
            self.input_params_dropped += lost(self.param_changes.count + self.modulations.count);
        }
        self.events.clear();
        self.param_changes.clear();
        self.modulations.clear();
        self.changed.fill(false);
        self.changed_len = 0;
        self.sysex = 0;
        sent
    }

    /// Sends parameter values to the plugin without processing audio.
    ///
    /// Use it when your app is not playing audio and you have set a parameter. Then call
    /// [`recv_deadline`](Self::recv_deadline) with no outputs. Events and changes you pushed stay for the next block.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Busy`]: the plugin has not finished the last block, or you have not called `recv_deadline` for
    ///   it.
    /// - [`ErrorKind::Gone`]: the server has ended, or the controller was dropped or deactivated.
    pub fn flush(&mut self) -> Result<(), ProcessError> {
        self.ready(Call::Flush)?;
        let header = Header {
            flush: true,
            reset: self.reset,
            frames: 0,
            restores: 0,
            steady_time: None,
            transport: None,
        };
        self.request(header, &[])
    }

    /// Sets how long [`recv_deadline`](Self::recv_deadline) keeps checking for the block before it sleeps. The default
    /// is zero: it sleeps at once, and the system wakes it when the block is there.
    ///
    /// Waking a sleeping thread takes a few microseconds. A plugin that is done within `dur` saves you that time, and
    /// the price is a busy core while you wait: up to `dur` for each call. It never goes on past the deadline.
    ///
    /// Use it when your blocks are very short and your plugins are quick, with a `dur` of 5 to 20 microseconds. Leave
    /// it at zero on a machine with few cores: while your thread checks, the server may need the core it runs on.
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
    /// For a block, this returns what the plugin says about needing more blocks: see [`ProcessStatus`]. For a flush,
    /// it returns `None`, because a flush has no such answer.
    ///
    /// `audio` is filled with the plugin's audio, one buffer per active output port. The notes and parameter values the
    /// plugin itself makes are in `out` afterwards. If `deadline` has passed already, this takes a block that has
    /// arrived.
    ///
    /// # Errors
    ///
    /// When this fails, fill your outputs with silence.
    ///
    /// - [`ErrorKind::TimedOut`]: the plugin was not done in time. You cannot wait for this block again: its audio is
    ///   dropped with its [`ProcessStatus`], and it is counted in [`blocks_lost`](ProcessorCounts::blocks_lost). Its
    ///   events, SysEx messages included, and parameter values come with a later block, at offset 0 and before that
    ///   block's own. What late blocks made has the room of one block
    ///   ([`Capacity::out_events`](crate::Capacity::out_events) and the like); the rest is counted in
    ///   [`Output::lost`]. Until the plugin is done, [`send`](Self::send) fails with [`ErrorKind::Busy`].
    /// - [`ErrorKind::Gone`]: the server has ended. This does not wait for the deadline.
    /// - [`ErrorKind::InvalidInput`]: you have sent nothing, or `audio` does not match the block. In the second case
    ///   you can call this again.
    /// - Any other kind: the plugin failed, as it would in your own process.
    pub fn recv_deadline(
        &mut self,
        deadline: Instant,
        audio: &mut [PlanesMut<'_, F>],
        out: &mut Output,
    ) -> Result<Option<ProcessStatus>, ProcessError> {
        out.clear();
        let Some(owed) = self.owed.as_ref().filter(|owed| !owed.missed) else {
            return Err(ProcessError::new(
                ErrorKind::InvalidInput,
                "recv: no answer is owed",
            ));
        };
        let (seq, flush, frames) = (owed.seq, owed.flush, owed.frames);
        let call = if flush { Call::Flush } else { Call::Process };
        if !flush
            && !fits(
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
                if let Some(owed) = &mut self.owed {
                    owed.missed = true;
                }
                if !flush {
                    self.blocks_lost += Losses::late(1);
                }
                return Err(ProcessError::new(ErrorKind::TimedOut, call.timed_out()));
            }
            Err(RecvReplyTimeoutError::Disconnected) => {
                self.owed = None;
                return Err(call.gone());
            }
            Err(_) => {
                self.owed = None;
                return Err(ProcessError::new(
                    ErrorKind::Malformed,
                    "recv: the answer was passed over",
                ));
            }
        };
        let values = self.owed.take().and_then(|owed| owed.values);
        // What late answers wrote is older than this one.
        let late = &mut self.late;
        for event in late.out.events() {
            out.push_event(event);
        }
        for change in late.out.params() {
            out.push_param(*change);
        }
        out.add_lost(late.out.lost().saturating_sub(late.lost));
        late.lost = late.out.lost();
        late.out.clear();
        let malformed =
            || ProcessError::new(ErrorKind::Malformed, "recv: an answer that cannot be read");
        let (failure, status, rest) = self
            .read_reply(len, values, Some(out))
            .ok_or_else(malformed)?;
        if let Some(failure) = failure {
            return Err(failure);
        }
        if flush {
            return Ok(None);
        }
        // A block that did not fail has an answer.
        let status = status.ok_or_else(malformed)?;
        block::get_audio(rest, audio, frames).ok_or_else(malformed)?;
        Ok(Some(status))
    }

    /// Returns whether your user is moving this parameter in the plugin's own window right now.
    ///
    /// Use it to pause automation while the user holds a knob. It is `false` after the plugin was deactivated or its
    /// server ended.
    ///
    /// For a CLAP plugin the answer is as of the last block or flush you received. For a VST 3 plugin it is as of the
    /// last message from the server.
    #[must_use]
    pub fn in_gesture(&self, id: ParamId) -> bool {
        !self.ended.load(Ordering::Acquire) && self.gestures.get(id)
    }

    /// Returns how many blocks, events and values were lost or refused so far, here and in the server.
    #[must_use]
    pub fn counts(&self) -> ProcessorCounts {
        let mut counts = self.server;
        counts.blocks_lost += self.blocks_lost;
        counts.input_events_dropped += self.input_events_dropped;
        counts.input_params_dropped += self.input_params_dropped;
        counts
    }

    /// Whether a request can be sent: takes the late answer that is in the way.
    fn ready(&mut self, call: Call) -> Result<(), ProcessError> {
        if self.ended.load(Ordering::Acquire) {
            return Err(call.gone());
        }
        match &self.owed {
            None => Ok(()),
            Some(owed) if owed.missed => self.take_late(call),
            Some(_) => Err(call.busy()),
        }
    }

    /// Takes the answer of a request that was given up, if it has arrived: its audio is dropped, its events and
    /// parameter values are kept for the next [`Output`].
    fn take_late(&mut self, call: Call) -> Result<(), ProcessError> {
        let Some(owed) = &self.owed else {
            return Ok(());
        };
        let len = match self.exchange.try_recv(owed.seq, &mut self.reply) {
            Ok(len) => len,
            Err(TryRecvReplyError::Empty) => return Err(call.busy()),
            Err(TryRecvReplyError::Disconnected) => return Err(call.gone()),
            Err(_) => {
                self.owed = None;
                return Ok(());
            }
        };
        let values = self.owed.take().and_then(|owed| owed.values);
        // One that cannot be read says nothing.
        let _ = self.read_reply(len, values, None);
        Ok(())
    }

    /// Reads the answer of `len` bytes, whose request carried `values`: its events and parameter values go into `out`,
    /// or, with
    /// `None`, are kept for the next one. Returns what failed and the bytes of the audio; `None` for an answer that
    /// cannot be read.
    #[allow(
        clippy::type_complexity,
        reason = "the three parts of a reply its two callers take apart at once"
    )]
    fn read_reply(
        &mut self,
        len: usize,
        values: Option<Generation>,
        mut out: Option<&mut Output>,
    ) -> Option<(Option<ProcessError>, Option<ProcessStatus>, &[u8])> {
        let mut get = Get::new(&self.reply[..len.min(self.reply.len())]);
        let head = Head::get(&mut get)?;
        let late = &mut self.late;
        for _ in 0..get.count()? {
            let event = block::get_out_event(&mut get)?;
            match &mut out {
                Some(out) => out.push_event(event),
                None => late.out.push_event(Timed::new(Samples::ZERO, event.value)),
            }
        }
        for _ in 0..get.count()? {
            let change = block::get_point(&mut get)?;
            match &mut out {
                Some(out) => out.push_param(change),
                None => late.out.push_param(Timed::new(Samples::ZERO, change.value)),
            }
        }
        gestures(&mut get, &self.gestures)?;
        self.server = head.counts;
        let lost = head.lost.saturating_sub(self.server_lost);
        match out {
            Some(out) => out.add_lost(lost),
            None => late.out.add_lost(lost),
        }
        self.server_lost = head.lost;
        if let Some(values) = values.filter(|_| head.settled) {
            self.values.applied(values);
        }
        Some((head.failure, head.status, get.rest()))
    }

    /// Whether the block is one the activation takes.
    fn check(&self, block: &Process<'_, '_, '_, F>) -> Result<(), ProcessError> {
        let invalid = |reason| Err(ProcessError::new(ErrorKind::InvalidInput, reason));
        let frames = block.frames.get();
        if frames == 0 {
            invalid("process: the block has no frames (`flush` gives values without one)")
        } else if frames > self.shape.max_block {
            invalid("process: the block is longer than the activation's largest block")
        } else if !block.audio_out.is_empty() {
            invalid("send: the outputs are given to `recv_deadline`")
        } else if !fits(block.audio_in.iter().copied(), &self.shape.inputs, frames) {
            invalid(
                "process: the block does not have one view per active input port, each of the block's frames",
            )
        } else {
            Ok(())
        }
    }

    /// Writes the request and sends it. The pushed lists go with a block alone.
    fn request(
        &mut self,
        mut header: Header,
        inputs: &[tutti_buffers::Planes<'_, F>],
    ) -> Result<(), ProcessError> {
        self.values.sweep();
        // Of the values just taken, which the server drops if it has run a restore since.
        header.restores = self.values.restores();
        let mut put = Put::new(&mut self.request);
        header.put(&mut put);
        let values = self.values.sendable(self.shape.param_changes);
        put.count(values);
        for (id, value) in self.values.first(values) {
            block::put_value(&mut put, id, value);
        }
        if header.flush {
            for _ in 0..3 {
                put.count(0);
            }
        } else {
            self.param_changes.put(&mut put);
            self.modulations.put(&mut put);
            self.events.put(&mut put);
            let frames = usize::try_from(header.frames).unwrap_or(usize::MAX);
            block::put_audio(&mut put, inputs, frames);
        }
        let Some(len) = put.written() else {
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
            Err(SendError::Disconnected) => return Err(call.gone()),
            Err(_) => {
                return Err(ProcessError::new(
                    ErrorKind::InvalidInput,
                    "send: the block does not fit the activation's slots",
                ));
            }
        };
        self.reset = false;
        self.owed = Some(Owed {
            seq,
            flush: header.flush,
            frames: usize::try_from(header.frames).unwrap_or(usize::MAX),
            missed: false,
            values: self.values.sent(values),
        });
        Ok(())
    }
}

/// The room for what late answers wrote: one block's.
fn late_capacity(shape: &Shape) -> Capacity {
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

/// Whether `views` are one per port of `ports`, each with its port's channels and at least `frames` frames.
fn fits<'a, F: Float>(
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
    fn busy(self) -> ProcessError {
        let reason = match self {
            Call::Process => "process: an answer is owed",
            Call::Flush => "flush: an answer is owed",
        };
        ProcessError::new(ErrorKind::Busy, reason)
    }

    fn gone(self) -> ProcessError {
        let reason = match self {
            Call::Process => "process: the activation or its server has ended",
            Call::Flush => "flush: the activation or its server has ended",
        };
        ProcessError::new(ErrorKind::Gone, reason)
    }

    fn timed_out(self) -> &'static str {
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

#[cfg(test)]
mod tests;
