//! A request's header: what it asks, and its block's transport.

use tutti_music::{BarNumber, BarPosition, BeatsPerBar, TimeSignature};
use tutti_plugin_types::Transport;
use tutti_units::{Beat, BeatDuration, Bpm, Frame, FrameOffset, LoopRange};

use super::bytes::{Get, Put, flag};

/// What a request asks and the block it is of.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Header {
    /// A flush, which has no audio, and no frames.
    pub flush: bool,
    /// The plugin is reset first.
    pub reset: bool,
    /// Every note that sounds is ended first, and its sound left.
    pub end_notes: bool,
    pub frames: u32,
    /// The turn of the changes pushed to this block, or 0 with none.
    pub pushed_at: u64,
    /// The mark of the values this request and the ones before it carry: the client's count of
    /// the values it has given.
    pub mark: u64,
    pub steady_time: Option<Frame>,
    pub transport: Option<Transport>,
}

const FLUSH: u8 = 1;
const RESET: u8 = 2;
const STEADY: u8 = 4;
const TRANSPORT: u8 = 8;
const END_NOTES: u8 = 16;

const PLAYING: u8 = 1;
const RECORDING: u8 = 2;
const LOOP: u8 = 4;
const TEMPO: u8 = 8;
const BAR: u8 = 16;
const BEAT: u8 = 32;
const PROJECT: u8 = 64;

impl Header {
    pub fn put(&self, put: &mut Put<'_>) {
        put.u8(flag(self.flush, FLUSH)
            | flag(self.reset, RESET)
            | flag(self.end_notes, END_NOTES)
            | flag(self.steady_time.is_some(), STEADY)
            | flag(self.transport.is_some(), TRANSPORT));
        put.u32(self.frames);
        put.u64(self.pushed_at);
        put.u64(self.mark);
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
            end_notes: is(END_NOTES),
            frames: get.u32()?,
            pushed_at: get.u64()?,
            mark: get.u64()?,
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
