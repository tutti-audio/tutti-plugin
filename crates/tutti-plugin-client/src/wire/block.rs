//! A block's request and reply as they lie in the exchange's slots: fixed-width fields, little-endian but for the
//! audio, which both processes read as they lie in memory, being on one machine.
//!
//! The client writes a request and reads a reply, the server the other way round. Every read checks its length and its
//! values: what the other process wrote is refused, never trusted, and no read panics.
//!
//! A request is a [`Header`], then the values, the parameter points, the modulations and the events, each list behind
//! its count, then the active inputs' planes. A reply is a [`Head`], then the events and the parameter points the plugin
//! wrote and the gestures that changed, each list behind its count, then the active outputs' planes.

use std::fmt::{self, Write as _};
use std::mem::size_of;

use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_midi1::channel_voice::{Message, NoteNumber};
use tutti_midi1::data_format::parse_exact;
use tutti_midi1::{Message as Midi1, MidiChannel};
use tutti_music::{BarNumber, BarPosition, BeatsPerBar, TimeSignature};
use tutti_plugin_types::{
    ErrorKind, Event, Expression, NoteId, OutEvent, OutNoteId, Output, ParamChange, ParamId,
    ParamModulation, ProcessorCounts, Setup, Transport,
};
use tutti_units::{
    Amplitude, Beat, BeatDuration, Bipolar, Bpm, Frame, FrameOffset, LoopRange, Losses, Normalized,
    Pan, Samples, Semitones, Velocity,
};

/// The most system exclusive bytes one block carries, as the in-process host's.
pub const SYSEX_BYTES: usize = 64 * 1024;

/// More than a request's or a reply's fields before its lists take.
const HEAD_ROOM: usize = 512;
/// The longest record of an event, without a system exclusive message's bytes.
const EVENT: usize = 24;
/// The record of a value: id and value.
const VALUE: usize = 12;
/// The record of a point or a modulation: offset, id and value.
const POINT: usize = 16;

/// The record of a gesture: id and whether one is open.
const GESTURE: usize = 5;

/// The bytes of text a failed block or flush carries: its reason, then its cause.
pub const TEXT: usize = 124;

/// What an activation fixes of its blocks: both sides make it from the same [`Setup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shape {
    pub max_block: usize,
    /// The channels of each active input port.
    pub inputs: Vec<usize>,
    /// The channels of each active output port.
    pub outputs: Vec<usize>,
    pub events: usize,
    /// The points and modulations of a block together, and the values beside them.
    pub points: usize,
    pub out_events: usize,
    pub out_points: usize,
    /// The bytes of a sample.
    pub sample: usize,
}

fn size(n: std::num::NonZeroU32) -> usize {
    usize::try_from(n.get()).unwrap_or(usize::MAX)
}

impl Shape {
    pub fn of<F: Float>(setup: &Setup) -> Shape {
        let active = |ports: &[Option<tutti_buffers::ChannelMap>]| {
            ports
                .iter()
                .flatten()
                .map(|map| map.channels().count())
                .collect()
        };
        Shape {
            max_block: setup.max_block.get(),
            inputs: active(setup.layout.inputs()),
            outputs: active(setup.layout.outputs()),
            events: size(setup.capacity.events),
            points: size(setup.capacity.points),
            out_events: size(setup.capacity.out_events),
            out_points: size(setup.capacity.out_points),
            sample: size_of::<F>(),
        }
    }

    /// The bytes of the planes of `ports` over `frames` frames.
    pub fn audio_len(&self, ports: &[usize], frames: usize) -> usize {
        ports
            .iter()
            .fold(0_usize, |all, &channels| all.saturating_add(channels))
            .saturating_mul(frames)
            .saturating_mul(self.sample)
    }

    /// The longest request.
    pub fn request_len(&self) -> usize {
        [
            HEAD_ROOM,
            self.points.saturating_mul(VALUE),
            self.points.saturating_mul(POINT),
            self.events.saturating_mul(EVENT),
            SYSEX_BYTES,
            self.audio_len(&self.inputs, self.max_block),
        ]
        .into_iter()
        .fold(0, usize::saturating_add)
    }

    /// The longest reply.
    pub fn reply_len(&self) -> usize {
        [
            HEAD_ROOM,
            self.out_events.saturating_mul(EVENT),
            self.out_points.saturating_mul(POINT),
            self.points.saturating_mul(GESTURE),
            self.audio_len(&self.outputs, self.max_block),
        ]
        .into_iter()
        .fold(0, usize::saturating_add)
    }
}

/// Writes fields into a buffer. One that does not fit is left out and marks the whole as not written.
pub struct Put<'a> {
    buf: &'a mut [u8],
    at: usize,
    full: bool,
}

impl<'a> Put<'a> {
    pub fn new(buf: &'a mut [u8]) -> Put<'a> {
        Put::at(buf, 0)
    }

    /// Writes on from `at`.
    pub fn at(buf: &'a mut [u8], at: usize) -> Put<'a> {
        Put {
            buf,
            at,
            full: false,
        }
    }

    /// The bytes written, when everything fit.
    pub fn written(&self) -> Option<usize> {
        (!self.full).then_some(self.at)
    }

    pub fn bytes(&mut self, bytes: &[u8]) {
        let end = self.at.saturating_add(bytes.len());
        match self.buf.get_mut(self.at..end) {
            Some(room) if !self.full => {
                room.copy_from_slice(bytes);
                self.at = end;
            }
            _ => self.full = true,
        }
    }

    pub fn u8(&mut self, v: u8) {
        self.bytes(&[v]);
    }

    pub fn u16(&mut self, v: u16) {
        self.bytes(&v.to_le_bytes());
    }

    pub fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }

    /// A count or an offset, which a block's limits keep inside a `u32`.
    pub fn count(&mut self, v: usize) {
        match u32::try_from(v) {
            Ok(v) => self.u32(v),
            Err(_) => self.full = true,
        }
    }

    pub fn i32(&mut self, v: i32) {
        self.bytes(&v.to_le_bytes());
    }

    pub fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }

    pub fn i64(&mut self, v: i64) {
        self.bytes(&v.to_le_bytes());
    }

    pub fn f64(&mut self, v: f64) {
        self.bytes(&v.to_le_bytes());
    }

    fn losses(&mut self, losses: Losses) {
        for n in [losses.lost, losses.evicted, losses.refused, losses.late] {
            self.u64(n);
        }
    }

    fn text(&mut self, text: &Text) {
        self.u8(text.len);
        self.u8(text.cause_at);
        self.bytes(&text.bytes[..usize::from(text.len)]);
    }
}

/// `text` cut at a character so that it is `most` bytes at most.
fn cut(text: &str, most: usize) -> &str {
    let mut end = text.len().min(most);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Reads fields from a buffer; `None` once there is not enough of it.
pub struct Get<'a>(&'a [u8]);

impl<'a> Get<'a> {
    pub fn new(buf: &'a [u8]) -> Get<'a> {
        Get(buf)
    }

    pub fn bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(taken)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.bytes(N)?.try_into().ok()
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.array::<1>().map(|[v]| v)
    }

    pub fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn count(&mut self) -> Option<usize> {
        usize::try_from(self.u32()?).ok()
    }

    pub fn i32(&mut self) -> Option<i32> {
        self.array().map(i32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }

    pub fn i64(&mut self) -> Option<i64> {
        self.array().map(i64::from_le_bytes)
    }

    pub fn f64(&mut self) -> Option<f64> {
        self.array().map(f64::from_le_bytes)
    }

    fn losses(&mut self) -> Option<Losses> {
        let mut losses = Losses::ZERO;
        losses.lost = self.u64()?;
        losses.evicted = self.u64()?;
        losses.refused = self.u64()?;
        losses.late = self.u64()?;
        Some(losses)
    }

    fn text(&mut self) -> Option<Text> {
        let len = self.u8()?;
        let cause_at = self.u8()?;
        if usize::from(len) > TEXT || cause_at > len {
            return None;
        }
        let read = std::str::from_utf8(self.bytes(usize::from(len))?).ok()?;
        if !read.is_char_boundary(usize::from(cause_at)) {
            return None;
        }
        let mut bytes = [0; TEXT];
        bytes[..read.len()].copy_from_slice(read.as_bytes());
        Some(Text {
            bytes,
            len,
            cause_at,
        })
    }

    /// What has not been read.
    pub fn rest(self) -> &'a [u8] {
        self.0
    }
}

/// What a request asks and the block it is of.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Header {
    /// A flush, which has no audio, and no frames.
    pub flush: bool,
    /// The plugin is reset first.
    pub reset: bool,
    pub frames: u32,
    /// The restores the controller had been asked for when the values were taken: the server drops the values of a
    /// request from before a restore it has run, which the state replaced.
    pub restores: u32,
    pub steady_time: Option<Frame>,
    pub transport: Option<Transport>,
}

const FLUSH: u8 = 1;
const RESET: u8 = 2;
const STEADY: u8 = 4;
const TRANSPORT: u8 = 8;

const PLAYING: u8 = 1;
const RECORDING: u8 = 2;
const LOOP: u8 = 4;
const TEMPO: u8 = 8;
const BAR: u8 = 16;
const BEAT: u8 = 32;
const PROJECT: u8 = 64;

fn flag(set: bool, bit: u8) -> u8 {
    if set { bit } else { 0 }
}

impl Header {
    pub fn put(&self, put: &mut Put<'_>) {
        put.u8(flag(self.flush, FLUSH)
            | flag(self.reset, RESET)
            | flag(self.steady_time.is_some(), STEADY)
            | flag(self.transport.is_some(), TRANSPORT));
        put.u32(self.frames);
        put.u32(self.restores);
        if let Some(time) = self.steady_time {
            put.u64(time.get());
        }
        if let Some(at) = &self.transport {
            put_transport(put, at);
        }
    }

    pub fn get(get: &mut Get<'_>) -> Option<Header> {
        let flags = get.u8()?;
        let is = |bit| flags & bit != 0;
        Some(Header {
            flush: is(FLUSH),
            reset: is(RESET),
            frames: get.u32()?,
            restores: get.u32()?,
            steady_time: if is(STEADY) {
                Some(Frame::new(get.u64()?))
            } else {
                None
            },
            transport: if is(TRANSPORT) {
                Some(get_transport(get)?)
            } else {
                None
            },
        })
    }
}

fn put_transport(put: &mut Put<'_>, at: &Transport) {
    put.u8(flag(at.playing, PLAYING)
        | flag(at.recording, RECORDING)
        | flag(at.loop_range.is_some(), LOOP)
        | flag(at.tempo.is_some(), TEMPO)
        | flag(at.bar.is_some(), BAR)
        | flag(at.beat.is_some(), BEAT)
        | flag(at.project_time.is_some(), PROJECT));
    if let Some(range) = at.loop_range {
        put.f64(range.start().get());
        put.f64(range.end().get());
    }
    if let Some(tempo) = at.tempo {
        put.f64(tempo.get());
    }
    if let Some(bar) = &at.bar {
        put.i64(bar.bar.get());
        put.u32(bar.beat_in_bar.get());
        put.f64(bar.bar_start.get());
        put.f64(bar.fraction.get());
        put.u32(bar.signature.beats_per_bar().get());
        put.u32(bar.signature.note_value().get());
    }
    if let Some(beat) = at.beat {
        put.f64(beat.get());
    }
    if let Some(time) = at.project_time {
        put.i64(time.get());
    }
}

#[expect(
    clippy::field_reassign_with_default,
    reason = "`Transport` is non-exhaustive: it cannot be built in one expression here"
)]
fn get_transport(get: &mut Get<'_>) -> Option<Transport> {
    let flags = get.u8()?;
    let is = |bit| flags & bit != 0;
    let mut at = Transport::default();
    at.playing = is(PLAYING);
    at.recording = is(RECORDING);
    if is(LOOP) {
        at.loop_range = Some(LoopRange::new(
            Beat::new(get.f64()?),
            Beat::new(get.f64()?),
        )?);
    }
    if is(TEMPO) {
        at.tempo = Some(Bpm::new(get.f64()?)?);
    }
    if is(BAR) {
        at.bar = Some(BarPosition {
            bar: BarNumber::new(get.i64()?),
            beat_in_bar: BeatsPerBar::new(get.u32()?)?,
            bar_start: Beat::new(get.f64()?),
            fraction: BeatDuration::new(get.f64()?),
            signature: TimeSignature::from_numbers(get.u32()?, get.u32()?)?,
        });
    }
    if is(BEAT) {
        at.beat = Some(Beat::new(get.f64()?));
    }
    if is(PROJECT) {
        at.project_time = Some(FrameOffset::new(get.i64()?));
    }
    Some(at)
}

const NOTE_ON: u8 = 0;
const NOTE_OFF: u8 = 1;
const CHOKE: u8 = 2;
const EXPRESSION: u8 = 3;
const MIDI: u8 = 4;
const SYSEX: u8 = 5;

/// A note id as CLAP and VST 3 write one: -1 is none.
const NO_ID: i32 = -1;

fn put_note(put: &mut Put<'_>, tag: u8, port: u16, channel: u16, key: NoteNumber) {
    put.u8(tag);
    put.u16(port);
    put.u16(channel);
    put.u8(key.get());
}

fn get_key(get: &mut Get<'_>) -> Option<NoteNumber> {
    NoteNumber::new(get.u8()?)
}

fn get_id(get: &mut Get<'_>) -> Option<Option<NoteId>> {
    match get.i32()? {
        NO_ID => Some(None),
        id => NoteId::new(id).map(Some),
    }
}

fn put_midi(put: &mut Put<'_>, port: u16, channel: u16, message: Message) {
    put.u8(MIDI);
    put.u16(port);
    put.u16(channel);
    // The channel travels beside the bytes, as an event has it.
    let bytes = MidiChannel::new(0).map(|zero| message.to_bytes(zero));
    let bytes = bytes.as_ref().map_or(&[][..], |bytes| bytes.as_slice());
    put.u8(u8::try_from(bytes.len()).unwrap_or(0));
    put.bytes(bytes);
}

fn get_midi(get: &mut Get<'_>) -> Option<(u16, u16, Message)> {
    let (port, channel) = (get.u16()?, get.u16()?);
    let len = usize::from(get.u8()?);
    match parse_exact(get.bytes(len)?)? {
        Midi1::ChannelVoice(_, message) => Some((port, channel, message)),
        _ => None,
    }
}

/// Writes `event` at `offset`; false for a kind this protocol does not know.
pub fn put_event(put: &mut Put<'_>, offset: u32, event: &Event<'_>) -> bool {
    put.u32(offset);
    match *event {
        Event::NoteOn {
            port,
            channel,
            key,
            velocity,
            id,
        } => {
            put_note(put, NOTE_ON, port, channel, key);
            put.f64(velocity.get());
            put.i32(id.map_or(NO_ID, NoteId::get));
        }
        Event::NoteOff {
            port,
            channel,
            key,
            velocity,
            id,
        } => {
            put_note(put, NOTE_OFF, port, channel, key);
            put.f64(velocity.get());
            put.i32(id.map_or(NO_ID, NoteId::get));
        }
        Event::NoteChoke {
            port,
            channel,
            key,
            id,
        } => {
            put_note(put, CHOKE, port, channel, key);
            put.i32(id.map_or(NO_ID, NoteId::get));
        }
        Event::NoteExpression {
            port,
            channel,
            key,
            id,
            expression,
        } => {
            put_note(put, EXPRESSION, port, channel, key);
            put.i32(id.map_or(NO_ID, NoteId::get));
            let (kind, value) = match expression {
                Expression::Volume(v) => (0, v.get()),
                Expression::Pan(v) => (1, v.get()),
                Expression::Tuning(v) => (2, v.get()),
                Expression::Vibrato(v) => (3, v.get()),
                Expression::Expression(v) => (4, v.get()),
                Expression::Brightness(v) => (5, v.get()),
                Expression::Pressure(v) => (6, v.get()),
            };
            put.u8(kind);
            put.f64(value);
        }
        Event::Midi {
            port,
            channel,
            message,
        } => put_midi(put, port, channel, message),
        Event::SysEx { port, data } => {
            put.u8(SYSEX);
            put.u16(port);
            put.count(data.len());
            put.bytes(data);
        }
        _ => return false,
    }
    true
}

fn get_expression(get: &mut Get<'_>) -> Option<Expression> {
    let (kind, value) = (get.u8()?, get.f64()?);
    Some(match kind {
        0 => Expression::Volume(Amplitude::new(value)?),
        1 => Expression::Pan(Pan::new(value)?),
        2 => Expression::Tuning(Semitones::new(value)),
        3 => Expression::Vibrato(Normalized::new(value)?),
        4 => Expression::Expression(Normalized::new(value)?),
        5 => Expression::Brightness(Normalized::new(value)?),
        6 => Expression::Pressure(Normalized::new(value)?),
        _ => return None,
    })
}

/// Reads an event and its offset.
pub fn get_event<'a>(get: &mut Get<'a>) -> Option<Timed<Event<'a>>> {
    let offset = Samples::new(get.count()?);
    let event = match get.u8()? {
        tag @ (NOTE_ON | NOTE_OFF) => {
            let (port, channel, key) = (get.u16()?, get.u16()?, get_key(get)?);
            let velocity = Velocity::new(get.f64()?)?;
            let id = get_id(get)?;
            if tag == NOTE_ON {
                Event::NoteOn {
                    port,
                    channel,
                    key,
                    velocity,
                    id,
                }
            } else {
                Event::NoteOff {
                    port,
                    channel,
                    key,
                    velocity,
                    id,
                }
            }
        }
        CHOKE => Event::NoteChoke {
            port: get.u16()?,
            channel: get.u16()?,
            key: get_key(get)?,
            id: get_id(get)?,
        },
        EXPRESSION => Event::NoteExpression {
            port: get.u16()?,
            channel: get.u16()?,
            key: get_key(get)?,
            id: get_id(get)?,
            expression: get_expression(get)?,
        },
        MIDI => {
            let (port, channel, message) = get_midi(get)?;
            Event::Midi {
                port,
                channel,
                message,
            }
        }
        SYSEX => {
            let port = get.u16()?;
            let len = get.count()?;
            Event::SysEx {
                port,
                data: get.bytes(len)?,
            }
        }
        _ => return None,
    };
    Some(Timed::new(offset, event))
}

fn put_out_event(put: &mut Put<'_>, offset: Samples, event: &OutEvent) {
    put.count(offset.get());
    match *event {
        OutEvent::NoteOn {
            port,
            channel,
            key,
            velocity,
            id,
        } => {
            put_note(put, NOTE_ON, port, channel, key);
            put.f64(velocity.get());
            put.i32(id.map_or(NO_ID, OutNoteId::get));
        }
        OutEvent::NoteOff {
            port,
            channel,
            key,
            velocity,
            id,
        } => {
            put_note(put, NOTE_OFF, port, channel, key);
            put.f64(velocity.get());
            put.i32(id.map_or(NO_ID, OutNoteId::get));
        }
        OutEvent::Midi {
            port,
            channel,
            message,
        } => put_midi(put, port, channel, message),
        // A kind this protocol does not know: the server is built with the types it sends.
        _ => put.u8(u8::MAX),
    }
}

/// Reads an event a plugin wrote and its offset.
pub fn get_out_event(get: &mut Get<'_>) -> Option<Timed<OutEvent>> {
    let offset = Samples::new(get.count()?);
    let event = match get.u8()? {
        tag @ (NOTE_ON | NOTE_OFF) => {
            let (port, channel, key) = (get.u16()?, get.u16()?, get_key(get)?);
            let velocity = Velocity::new(get.f64()?)?;
            let id = match get.i32()? {
                NO_ID => None,
                id => Some(OutNoteId::new(id)?),
            };
            if tag == NOTE_ON {
                OutEvent::NoteOn {
                    port,
                    channel,
                    key,
                    velocity,
                    id,
                }
            } else {
                OutEvent::NoteOff {
                    port,
                    channel,
                    key,
                    velocity,
                    id,
                }
            }
        }
        MIDI => {
            let (port, channel, message) = get_midi(get)?;
            OutEvent::Midi {
                port,
                channel,
                message,
            }
        }
        _ => return None,
    };
    Some(Timed::new(offset, event))
}

/// Writes a parameter change at `offset`.
pub fn put_point(put: &mut Put<'_>, offset: Samples, change: ParamChange) {
    put.count(offset.get());
    put.u32(change.id.get());
    put.f64(change.value.get());
}

pub fn get_point(get: &mut Get<'_>) -> Option<Timed<ParamChange>> {
    let offset = Samples::new(get.count()?);
    let id = ParamId::new(get.u32()?);
    let value = Normalized::new(get.f64()?)?;
    Some(Timed::new(offset, ParamChange { id, value }))
}

/// Writes a modulation at `offset`.
pub fn put_modulation(put: &mut Put<'_>, offset: Samples, modulation: ParamModulation) {
    put.count(offset.get());
    put.u32(modulation.id.get());
    put.f64(modulation.amount.get());
}

pub fn get_modulation(get: &mut Get<'_>) -> Option<Timed<ParamModulation>> {
    let offset = Samples::new(get.count()?);
    let id = ParamId::new(get.u32()?);
    let amount = Bipolar::new(get.f64()?)?;
    Some(Timed::new(offset, ParamModulation { id, amount }))
}

/// Writes whether a gesture is open on `id`.
pub fn put_gesture(put: &mut Put<'_>, id: ParamId, open: bool) {
    put.u32(id.get());
    put.u8(u8::from(open));
}

pub fn get_gesture(get: &mut Get<'_>) -> Option<(ParamId, bool)> {
    let id = ParamId::new(get.u32()?);
    Some((id, get.u8()? != 0))
}

/// Writes a value set for a parameter.
pub fn put_value(put: &mut Put<'_>, id: ParamId, value: Normalized) {
    put.u32(id.get());
    put.f64(value.get());
}

pub fn get_value(get: &mut Get<'_>) -> Option<ParamChange> {
    let id = ParamId::new(get.u32()?);
    let value = Normalized::new(get.f64()?)?;
    Some(ParamChange { id, value })
}

/// Writes the first `frames` frames of each plane of `ports`. The views hold that many: the caller has checked.
pub fn put_audio<F: Float>(put: &mut Put<'_>, ports: &[Planes<'_, F>], frames: usize) {
    for port in ports {
        for plane in port.iter() {
            put.bytes(bytemuck::cast_slice(plane.get(..frames).unwrap_or(plane)));
        }
    }
}

/// Reads `frames` frames into each plane of `ports`; `None` when `audio` is not exactly what they take.
pub fn get_audio<F: Float>(
    audio: &[u8],
    ports: &mut [PlanesMut<'_, F>],
    frames: usize,
) -> Option<()> {
    let mut get = Get::new(audio);
    for port in ports {
        for plane in port.iter_mut() {
            let plane: &mut [u8] = bytemuck::cast_slice_mut(plane.get_mut(..frames)?);
            plane.copy_from_slice(get.bytes(plane.len())?);
        }
    }
    get.rest().is_empty().then_some(())
}

/// A failure's reason and then its cause, inline, so that an audio thread writes and reads one without allocating.
/// The reason has all the room it needs before the cause has any; what does not fit is cut at a character.
///
/// As an error it is the cause, which is what a failure's [`source`](std::error::Error::source) gives.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Text {
    bytes: [u8; TEXT],
    len: u8,
    /// Where the cause starts; [`len`](Self::len) when there is none.
    cause_at: u8,
}

impl Text {
    pub fn new(reason: impl fmt::Display, cause: Option<impl fmt::Display>) -> Text {
        let mut text = Text {
            bytes: [0; TEXT],
            len: 0,
            cause_at: 0,
        };
        // A write that fails is one that was cut.
        let _ = write!(text, "{reason}");
        text.cause_at = text.len;
        if let Some(cause) = cause {
            let _ = write!(text, "{cause}");
        }
        text
    }

    fn all(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or_default()
    }

    pub fn reason(&self) -> &str {
        self.all()
            .get(..usize::from(self.cause_at))
            .unwrap_or_default()
    }

    pub fn cause(&self) -> Option<&str> {
        self.all()
            .get(usize::from(self.cause_at)..)
            .filter(|cause| !cause.is_empty())
    }
}

impl fmt::Write for Text {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let at = usize::from(self.len);
        let taken = cut(text, TEXT - at);
        self.bytes[at..at + taken.len()].copy_from_slice(taken.as_bytes());
        // No longer than `TEXT`, which a byte holds.
        self.len = u8::try_from(at + taken.len()).unwrap_or(0);
        // An error stops what is being formatted, so nothing is written after a cut.
        if taken.len() == text.len() {
            Ok(())
        } else {
            Err(fmt::Error)
        }
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.cause().unwrap_or_default())
    }
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Text")
            .field("reason", &self.reason())
            .field("cause", &self.cause())
            .finish()
    }
}

impl std::error::Error for Text {}

/// Why a block, a flush or the reset before it failed on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failure {
    pub kind: ErrorKind,
    pub text: Text,
}

/// What a reply says besides what the plugin wrote.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Head {
    pub failure: Option<Failure>,
    /// Whether no value given to the processor still waits for the plugin.
    pub settled: bool,
    /// The server's processor's counts, cumulative.
    pub counts: ProcessorCounts,
    /// What the server's `Output` has lost, cumulative.
    pub lost: Losses,
}

const KINDS: [ErrorKind; 13] = [
    ErrorKind::Refused,
    ErrorKind::Malformed,
    ErrorKind::Incompatible,
    ErrorKind::NotFound,
    ErrorKind::Unsupported,
    ErrorKind::InvalidInput,
    ErrorKind::Busy,
    ErrorKind::Gone,
    ErrorKind::MainThread,
    ErrorKind::Panicked,
    ErrorKind::Io,
    ErrorKind::OutOfMemory,
    ErrorKind::TimedOut,
];

impl Head {
    pub fn put(&self, put: &mut Put<'_>) {
        match &self.failure {
            None => put.u8(0),
            Some(failure) => {
                let code = KINDS.iter().position(|&kind| kind == failure.kind);
                // A kind added since is told as the plugin's refusal.
                put.u8(u8::try_from(code.map_or(1, |code| code + 1)).unwrap_or(1));
                put.text(&failure.text);
            }
        }
        put.u8(u8::from(self.settled));
        let counts = &self.counts;
        for losses in [
            counts.blocks_lost,
            counts.events_lost,
            counts.events_dropped,
            counts.params_dropped,
            self.lost,
        ] {
            put.losses(losses);
        }
        for n in [
            counts.notes_untracked,
            counts.notes_as_midi,
            counts.panics,
            counts.ara_reads_refused,
        ] {
            put.u64(n);
        }
    }

    pub fn get(get: &mut Get<'_>) -> Option<Head> {
        let failure = match get.u8()? {
            0 => None,
            code => {
                let kind = *KINDS.get(usize::from(code) - 1)?;
                let text = get.text()?;
                Some(Failure { kind, text })
            }
        };
        let settled = get.u8()? != 0;
        let mut counts = ProcessorCounts::default();
        counts.blocks_lost = get.losses()?;
        counts.events_lost = get.losses()?;
        counts.events_dropped = get.losses()?;
        counts.params_dropped = get.losses()?;
        let lost = get.losses()?;
        counts.notes_untracked = get.u64()?;
        counts.notes_as_midi = get.u64()?;
        counts.panics = get.u64()?;
        counts.ara_reads_refused = get.u64()?;
        Some(Head {
            failure,
            settled,
            counts,
            lost,
        })
    }
}

/// Writes what the plugin wrote, as `out` has it.
pub fn put_output(put: &mut Put<'_>, out: &Output) {
    put.count(out.events().len());
    for event in out.events() {
        put_out_event(put, event.offset, &event.value);
    }
    put.count(out.params().len());
    for change in out.params() {
        put_point(put, change.offset, change.value);
    }
}

impl fmt::Debug for Put<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Put").field("at", &self.at).finish()
    }
}

impl fmt::Debug for Get<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Get").field("left", &self.0.len()).finish()
    }
}

#[cfg(test)]
mod tests;
