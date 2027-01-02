//! A block's request and reply as they lie in the exchange's slots: fixed-width fields,
//! little-endian but for the audio, which both processes read as they lie in memory, being on one
//! machine.
//!
//! The client writes a request and reads a reply, the server the other way round. Every read checks
//! its length and its values: what the other process wrote is refused, never trusted, and no read
//! panics.
//!
//! A request is a [`Header`], then the values, the parameter changes, the modulations and the
//! events, each list behind its count, then the active inputs' planes. A reply is a [`Head`], then
//! the events and the parameter changes the plugin wrote and the gestures that changed, each list
//! behind its count, then the active outputs' planes.

use std::mem::size_of;

use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_plugin_types::MAX_SYSEX_BYTES;
use tutti_plugin_types::{ParamChange, ParamId, ParamModulation, Setup};
use tutti_units::{Bipolar, Normalized, Samples};

mod bytes;
mod events;
mod head;
mod header;

pub use bytes::{Get, Put};
pub use events::{get_event, get_out_event, put_event};
pub use head::{Head, put_output};
pub use header::Header;

/// More than a request's or a reply's fields before its lists take.
const HEAD_ROOM: usize = 512;
/// The longest record of an event, without a system exclusive message's bytes.
const EVENT: usize = 24;
/// The record of a value: id, value and turn.
const VALUE: usize = 20;
/// The record of a parameter change or a modulation: offset, id and value.
const CHANGE: usize = 16;

/// The record of a gesture: id, number and whether one is open.
const GESTURE: usize = 9;

/// What an activation fixes of its blocks: both sides make it from the same [`Setup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shape {
    pub max_block: usize,
    /// The channels of each active input port.
    pub inputs: Vec<usize>,
    /// The channels of each active output port.
    pub outputs: Vec<usize>,
    pub events: usize,
    /// The places for Note Offs beyond `events`.
    pub notes: usize,
    /// The parameter changes and modulations of a block together, and the values beside them.
    pub param_changes: usize,
    pub out_events: usize,
    pub out_sysex_bytes: usize,
    pub out_param_changes: usize,
    /// The bytes of a sample.
    pub sample: usize,
}

fn size(n: std::num::NonZeroU32) -> usize {
    usize::try_from(n.get()).unwrap_or(usize::MAX)
}

impl Shape {
    pub fn new<F: Float>(setup: &Setup) -> Shape {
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
            notes: size(setup.capacity.notes),
            param_changes: size(setup.capacity.param_changes),
            out_events: size(setup.capacity.out_events),
            out_sysex_bytes: size(setup.capacity.out_sysex_bytes),
            out_param_changes: size(setup.capacity.out_param_changes),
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
            self.param_changes.saturating_mul(VALUE),
            self.param_changes.saturating_mul(CHANGE),
            self.events.saturating_add(self.notes).saturating_mul(EVENT),
            MAX_SYSEX_BYTES,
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
            self.out_sysex_bytes,
            self.out_param_changes.saturating_mul(CHANGE),
            self.param_changes.saturating_mul(GESTURE),
            self.audio_len(&self.outputs, self.max_block),
        ]
        .into_iter()
        .fold(0, usize::saturating_add)
    }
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

/// Writes the number of the latest gesture on `id` among its, and whether that is open.
pub fn put_gesture(put: &mut Put<'_>, id: ParamId, number: u32, open: bool) {
    put.u32(id.get());
    put.u32(number);
    put.u8(u8::from(open));
}

pub fn get_gesture(get: &mut Get<'_>) -> Option<(ParamId, u32, bool)> {
    let id = ParamId::new(get.u32()?);
    let number = get.u32()?;
    Some((id, number, get.u8()? != 0))
}

/// Writes a value set for a parameter, the act of `turn`.
pub fn put_value(put: &mut Put<'_>, id: ParamId, value: Normalized, turn: u64) {
    put.u32(id.get());
    put.f64(value.get());
    put.u64(turn);
}

pub fn get_value(get: &mut Get<'_>) -> Option<(ParamChange, u64)> {
    let id = ParamId::new(get.u32()?);
    let value = Normalized::new(get.f64()?)?;
    Some((ParamChange { id, value }, get.u64()?))
}

/// Writes the first `frames` frames of each plane of `ports`. The views hold that many: the caller
/// has checked.
pub fn put_audio<F: Float>(put: &mut Put<'_>, ports: &[Planes<'_, F>], frames: usize) {
    for port in ports {
        for plane in port.iter() {
            put.bytes(bytemuck::cast_slice(plane.get(..frames).unwrap_or(plane)));
        }
    }
}

/// Reads `frames` frames into each plane of `ports`; `None` when `audio` is not exactly what they
/// take.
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

#[cfg(test)]
mod tests;
