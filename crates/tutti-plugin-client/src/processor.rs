//! The audio thread's half of an activated plugin: a block goes to the server with [`Processor::send`] and comes back
//! with [`Processor::recv_deadline`]. Nothing here allocates, locks or touches the channel.

use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use tutti_buffers::{Float, PlanesMut};
use tutti_events::Timed;
use tutti_ipc_exchange::{RecvReplyTimeoutError, Requester, SendError, Seq, TryRecvReplyError};
use tutti_plugin_types::{
    Error, ErrorKind, Event, InstanceId, OutEvent, Output, ParamChange, ParamId, ParamModulation,
    Process, ProcessorCounts,
};
use tutti_rt_seqlock::Generation;
use tutti_units::{Losses, Samples};

use crate::gestures::Gestures;
use crate::values::Waiting;
use crate::wire::block::{self, Get, Head, Header, Put, SYSEX_BYTES, Shape, Text};

/// Why a push was refused. What the plugin itself does not take is refused in the server and counted
/// ([`ProcessorCounts`]), so this is only what does not fit or is out of order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PushErrorKind {
    /// The block's list is at its capacity: the events at [`Capacity::events`](tutti_plugin_types::Capacity::events),
    /// their system exclusive bytes at 64 KiB a block, the parameter changes and modulations together at
    /// [`Capacity::points`](tutti_plugin_types::Capacity::points).
    Full,
    /// The offset is before that of the last one pushed by the same call.
    Unsorted,
    /// The offset is at or past the activation's largest block.
    PastBlock,
}

/// A push that was refused, and the item it was given.
pub struct PushError<T> {
    kind: PushErrorKind,
    item: T,
}

impl<T> PushError<T> {
    /// Why the push was refused.
    #[must_use]
    pub fn kind(&self) -> PushErrorKind {
        self.kind
    }

    /// The item, given back.
    pub fn into_inner(self) -> T {
        self.item
    }
}

impl<T: fmt::Debug> fmt::Debug for PushError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushError")
            .field("kind", &self.kind)
            .field("item", &self.item)
            .finish()
    }
}

impl<T> fmt::Display for PushError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.kind {
            PushErrorKind::Full => "push: the block's list is full",
            PushErrorKind::Unsorted => "push: the offset is before the last one pushed",
            PushErrorKind::PastBlock => "push: the offset is past the largest block",
        })
    }
}

impl<T: fmt::Debug> std::error::Error for PushError<T> {}

/// Why a block or a flush was not sent or gave no result. It is built without allocating; off the audio thread `?`
/// turns it into an [`Error`].
///
/// The caller writes silence to the outputs of a block that returned one. Its reason and its cause lie inline, cut to
/// 124 bytes together, the reason first.
#[derive(Debug)]
pub struct ProcessError {
    kind: ErrorKind,
    text: Text,
}

// Small enough to return in a `Result`: `clippy::result_large_err` refuses 128 bytes and more.
const _: () = assert!(size_of::<ProcessError>() < 128);

impl ProcessError {
    fn new(kind: ErrorKind, reason: &str) -> ProcessError {
        ProcessError {
            kind,
            text: Text::new(reason, None::<&str>),
        }
    }

    /// What the caller acts on.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The reason, as `Display` prints it. A failure of the plugin's has the in-process host's words.
    pub fn reason(&self) -> &str {
        self.text.reason()
    }
}

impl fmt::Display for ProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason())
    }
}

impl std::error::Error for ProcessError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.text
            .cause()
            .map(|_| &self.text as &(dyn std::error::Error + 'static))
    }
}

impl From<ProcessError> for Error {
    fn from(failed: ProcessError) -> Error {
        let error = Error::new(failed.kind, failed.reason());
        match failed.text.cause() {
            None => error,
            Some(_) => error.with_source(failed.text),
        }
    }
}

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

    fn check(&self, offset: Samples, max_block: usize, room: bool) -> Result<(), PushErrorKind> {
        if offset.get() >= max_block {
            Err(PushErrorKind::PastBlock)
        } else if self.last.is_some_and(|last| offset < last) {
            Err(PushErrorKind::Unsorted)
        } else if !room {
            Err(PushErrorKind::Full)
        } else {
            Ok(())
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
    /// A wait for it ran out: its audio is no longer wanted.
    missed: bool,
    /// What is applied if the server says the plugin has taken every value.
    values: Option<Generation>,
}

/// What a late answer wrote, for the next [`Output`].
struct Late {
    events: Vec<OutEvent>,
    params: Vec<ParamChange>,
    lost: Losses,
    most_events: usize,
    most_params: usize,
}

/// The audio-thread half of an activated plugin in a server, for samples of type `F`: the in-process host's
/// `Processor`, with its `process` in two calls, [`send`](Self::send) and [`recv_deadline`](Self::recv_deadline).
///
/// None of its methods allocates, locks or touches the channel to the server, and only `recv_deadline` waits.
///
/// One request is out at a time. A caller that drives several plugins sends to each and then receives from each, and
/// they run at the same time.
///
/// ```
/// use std::time::Instant;
/// use tutti_plugin_client::tutti_buffers::{Planes, PlanesMut};
/// use tutti_plugin_client::{Output, Process, ProcessError, Processor};
///
/// /// Two plugins in a row, the second a block behind the first, so that they run side by side.
/// fn callback<'a>(
///     first: &mut Processor<f32>,
///     second: &mut Processor<f32>,
///     block: Process<'_, '_, '_, f32>,
///     between: &'a mut [PlanesMut<'a, f32>],
///     audio: &mut [PlanesMut<'_, f32>],
///     out: &mut Output,
///     deadline: Instant,
/// ) -> Result<(), ProcessError> {
///     let frames = block.frames;
///     first.send(&block)?;
///     // `between` still has the first plugin's last block.
///     let before = [Planes::from(between[0].reborrow())];
///     second.send(&Process::new(frames).audio_in(&before))?;
///     first.recv_deadline(deadline, between, out)?;
///     second.recv_deadline(deadline, audio, out)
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
    request: Box<[u8]>,
    reply: Box<[u8]>,
    events: List,
    sysex: usize,
    points: List,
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
    events_dropped: Losses,
    params_dropped: Losses,
    width: PhantomData<fn(F) -> F>,
}

impl<F: Float> Processor<F> {
    /// A processor over `exchange`, whose slots are `shape`'s.
    pub(crate) fn new(
        instance: InstanceId,
        exchange: Requester,
        shape: Shape,
        values: Waiting,
        gestures: Arc<Gestures>,
        ended: Arc<AtomicBool>,
        alive: Arc<()>,
    ) -> Processor<F> {
        // The exchange was made of these lengths, so they fit memory.
        let events = shape.events.saturating_mul(24) + SYSEX_BYTES;
        let points = shape.points.saturating_mul(16);
        Processor {
            instance,
            exchange,
            ended,
            _alive: alive,
            request: vec![0; shape.request_len()].into_boxed_slice(),
            reply: vec![0; shape.reply_len()].into_boxed_slice(),
            events: List::new(events),
            sysex: 0,
            points: List::new(points),
            modulations: List::new(points),
            values,
            gestures,
            reset: false,
            owed: None,
            late: Late {
                events: Vec::with_capacity(shape.out_events),
                params: Vec::with_capacity(shape.out_points),
                lost: Losses::ZERO,
                most_events: shape.out_events,
                most_params: shape.out_points,
            },
            server: ProcessorCounts::default(),
            server_lost: Losses::ZERO,
            blocks_lost: Losses::ZERO,
            events_dropped: Losses::ZERO,
            params_dropped: Losses::ZERO,
            shape,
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

    /// Gives the next block an event, as the in-process host's `push_event`. What the plugin's port does not take is
    /// refused by the server, which counts it in [`ProcessorCounts::events_dropped`].
    ///
    /// # Errors
    ///
    /// A [`PushError`] giving the event back, counted: it does not fit or is out of order.
    pub fn push_event<'a>(
        &mut self,
        event: Timed<Event<'a>>,
    ) -> Result<(), PushError<Timed<Event<'a>>>> {
        let bytes = match event.value {
            Event::SysEx { data, .. } => data.len(),
            _ => 0,
        };
        let room = self.events.count < self.shape.events && bytes <= SYSEX_BYTES - self.sysex;
        let taken = self
            .events
            .check(event.offset, self.shape.max_block, room)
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
                self.events_dropped += Losses::refused(1);
                Err(PushError { kind, item: event })
            }
        }
    }

    /// Gives the next block a parameter change, as the in-process host's `push_param`. A parameter the plugin does not
    /// have or does not take is refused by the server, which counts it in [`ProcessorCounts::params_dropped`].
    ///
    /// # Errors
    ///
    /// A [`PushError`] giving the change back, counted: it does not fit or is out of order.
    pub fn push_param(
        &mut self,
        change: Timed<ParamChange>,
    ) -> Result<(), PushError<Timed<ParamChange>>> {
        let room = self.points.count + self.modulations.count < self.shape.points;
        let taken = self
            .points
            .check(change.offset, self.shape.max_block, room)
            .and_then(|()| {
                let write = |put: &mut Put<'_>| {
                    block::put_point(put, change.offset, change.value);
                    true
                };
                let appended = self.points.append(change.offset, write);
                appended.then_some(()).ok_or(PushErrorKind::Full)
            });
        taken.map_err(|kind| {
            self.params_dropped += Losses::refused(1);
            PushError { kind, item: change }
        })
    }

    /// Gives the next block a parameter modulation, as the in-process host's `push_modulation`, with the server's
    /// refusals counted as [`push_param`](Self::push_param)'s are.
    ///
    /// # Errors
    ///
    /// A [`PushError`] giving the modulation back, counted: it does not fit or is out of order.
    pub fn push_modulation(
        &mut self,
        modulation: Timed<ParamModulation>,
    ) -> Result<(), PushError<Timed<ParamModulation>>> {
        let room = self.points.count + self.modulations.count < self.shape.points;
        let taken = self
            .modulations
            .check(modulation.offset, self.shape.max_block, room)
            .and_then(|()| {
                let write = |put: &mut Put<'_>| {
                    block::put_modulation(put, modulation.offset, modulation.value);
                    true
                };
                let appended = self.modulations.append(modulation.offset, write);
                appended.then_some(()).ok_or(PushErrorKind::Full)
            });
        taken.map_err(|kind| {
            self.params_dropped += Losses::refused(1);
            PushError {
                kind,
                item: modulation,
            }
        })
    }

    /// Has the plugin reset, as the in-process host's `reset`, before the next block or flush that is sent. It is never
    /// refused: it is the repair for the note-offs a refused [`send`](Self::send) dropped. A plugin that refuses the
    /// reset fails that block with a reason that starts with `reset: `.
    pub fn reset(&mut self) {
        self.reset = true;
    }

    /// Hands a block to the server, with what was pushed since the last send and the values set on the controller.
    /// It never waits. [`Process::audio_in`] holds the inputs, one view per active input port;
    /// [`Process::audio_out`] stays empty, as the outputs are given to [`recv_deadline`](Self::recv_deadline).
    ///
    /// # Errors
    ///
    /// Nothing was sent. What was pushed is dropped and counted, as in process for a block that does not run, the block
    /// is counted in [`blocks_lost`](ProcessorCounts::blocks_lost), and the values set stay for the next send.
    ///
    /// - [`ErrorKind::Busy`]: an answer is owed. Either [`recv_deadline`](Self::recv_deadline) has not been called for
    ///   the last send, or it timed out and the plugin still runs.
    /// - [`ErrorKind::Gone`]: the server has ended, or the controller was dropped or deactivated.
    /// - [`ErrorKind::InvalidInput`]: the block has no frames or is longer than the largest block, has another number
    ///   of views than the active ports or a view that does not hold its port's channels and the block's frames, or has
    ///   output views.
    pub fn send(&mut self, block: &Process<'_, '_, '_, F>) -> Result<(), ProcessError> {
        let sent = self.ready(Call::Process).and_then(|()| {
            self.check(block)?;
            let header = Header {
                flush: false,
                reset: self.reset,
                // Checked to be no longer than the largest block.
                frames: u32::try_from(block.frames.get()).unwrap_or(u32::MAX),
                restores: self.values.restores(),
                steady_time: block.steady_time,
                transport: block.transport,
            };
            self.request(header, block.audio_in)
        });
        if sent.is_err() {
            self.blocks_lost += Losses::refused(1);
            self.events_dropped += lost(self.events.count);
            self.params_dropped += lost(self.points.count + self.modulations.count);
        }
        self.events.clear();
        self.points.clear();
        self.modulations.clear();
        self.sysex = 0;
        sent
    }

    /// Hands the server a flush, as the in-process host's `flush`: the values set, with no audio, for an app that runs
    /// no blocks. What was pushed stays for the next block. Its answer is taken with
    /// [`recv_deadline`](Self::recv_deadline), which needs no output views.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Busy`] and [`ErrorKind::Gone`] as [`send`](Self::send). A flush is no block, and counts none.
    pub fn flush(&mut self) -> Result<(), ProcessError> {
        self.ready(Call::Flush)?;
        let header = Header {
            flush: true,
            reset: self.reset,
            frames: 0,
            restores: self.values.restores(),
            steady_time: None,
            transport: None,
        };
        self.request(header, &[])
    }

    /// Takes the answer to the last [`send`](Self::send) or [`flush`](Self::flush), waiting until `deadline` at most.
    /// `audio` takes the outputs of a block, one view per active output port, each of the block's frames, and `out` the
    /// events and parameter points the plugin wrote, those of a late answer first, at offset 0. A deadline that has
    /// passed takes what has arrived.
    ///
    /// # Errors
    ///
    /// The caller writes silence to the outputs.
    ///
    /// - [`ErrorKind::TimedOut`]: no answer by the deadline. The plugin still runs the block: its audio is dropped and
    ///   counted ([`Losses::late`]), and what it writes comes with a later block.
    /// - [`ErrorKind::Gone`]: the server has ended. It ends a wait at once, however far the deadline.
    /// - [`ErrorKind::InvalidInput`]: nothing is owed, or the views are not the block's (the answer is still owed).
    /// - Otherwise the plugin's failure, with the in-process host's kind and reason.
    pub fn recv_deadline(
        &mut self,
        deadline: Instant,
        audio: &mut [PlanesMut<'_, F>],
        out: &mut Output,
    ) -> Result<(), ProcessError> {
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
        for event in self.late.events.drain(..) {
            out.push_event(Samples::ZERO, event);
        }
        for change in self.late.params.drain(..) {
            out.push_param(Samples::ZERO, change);
        }
        out.add_lost(std::mem::replace(&mut self.late.lost, Losses::ZERO));
        let mut get = Get::new(&self.reply[..len.min(self.reply.len())]);
        let malformed =
            || ProcessError::new(ErrorKind::Malformed, "recv: an answer that cannot be read");
        let head = Head::get(&mut get).ok_or_else(malformed)?;
        for _ in 0..get.count().ok_or_else(malformed)? {
            let event = block::get_out_event(&mut get).ok_or_else(malformed)?;
            out.push_event(event.offset, event.value);
        }
        for _ in 0..get.count().ok_or_else(malformed)? {
            let change = block::get_point(&mut get).ok_or_else(malformed)?;
            out.push_param(change.offset, change.value);
        }
        gestures(&mut get, &self.gestures).ok_or_else(malformed)?;
        self.server = head.counts;
        out.add_lost(head.lost.saturating_sub(self.server_lost));
        self.server_lost = head.lost;
        if let Some(values) = values.filter(|_| head.settled) {
            self.values.applied(values);
        }
        if let Some(failure) = head.failure {
            let error = ProcessError {
                kind: failure.kind,
                text: failure.text,
            };
            return Err(error);
        }
        if flush {
            return Ok(());
        }
        block::get_audio(get.rest(), audio, frames).ok_or_else(malformed)
    }

    /// Whether the plugin's user has a gesture open on the parameter `id`, as the in-process host's `in_gesture`: for a
    /// CLAP plugin as of the last answer taken, for a VST 3 plugin as of the last edit the server told of, with or
    /// without blocks. None is open once the controller was dropped or deactivated or the server has ended.
    #[must_use]
    pub fn in_gesture(&self, id: ParamId) -> bool {
        !self.ended.load(Ordering::Acquire) && self.gestures.get(id)
    }

    /// The counts of this processor, as the in-process host's: what was refused and lost here, and what the server had
    /// counted at its last answer.
    #[must_use]
    pub fn counts(&self) -> ProcessorCounts {
        let mut counts = self.server;
        counts.blocks_lost += self.blocks_lost;
        counts.events_dropped += self.events_dropped;
        counts.params_dropped += self.params_dropped;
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

    /// Takes the answer of a request that was given up, if it has arrived: its audio is dropped, its events and points
    /// are kept for the next [`Output`].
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
        let mut get = Get::new(&self.reply[..len.min(self.reply.len())]);
        let Some(head) = Head::get(&mut get) else {
            return Ok(());
        };
        let late = &mut self.late;
        for _ in 0..get.count().unwrap_or(0) {
            let Some(event) = block::get_out_event(&mut get) else {
                return Ok(());
            };
            if late.events.len() < late.most_events {
                late.events.push(event.value);
            } else {
                late.lost += Losses::lost(1);
            }
        }
        for _ in 0..get.count().unwrap_or(0) {
            let Some(change) = block::get_point(&mut get) else {
                return Ok(());
            };
            if late.params.len() < late.most_params {
                late.params.push(change.value);
            } else {
                late.lost += Losses::lost(1);
            }
        }
        if gestures(&mut get, &self.gestures).is_none() {
            return Ok(());
        }
        self.server = head.counts;
        late.lost += head.lost.saturating_sub(self.server_lost);
        self.server_lost = head.lost;
        if let Some(values) = values.filter(|_| head.settled) {
            self.values.applied(values);
        }
        Ok(())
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
        header: Header,
        inputs: &[tutti_buffers::Planes<'_, F>],
    ) -> Result<(), ProcessError> {
        self.values.sweep();
        let mut put = Put::new(&mut self.request);
        header.put(&mut put);
        let values = self.values.sendable(self.shape.points);
        put.count(values);
        for (id, value) in self.values.first(values) {
            block::put_value(&mut put, id, value);
        }
        if header.flush {
            for _ in 0..3 {
                put.count(0);
            }
        } else {
            self.points.put(&mut put);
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
