//! The CLAP audio path: the binding's processor, and the buffers the layer owns for the ports that are off.

use std::collections::TryReserveError;

use arrayvec::ArrayVec;
use tutti_buffers::{ChannelCount, Float, Planes, PlanesMut};
use tutti_clap::{
    AudioBuffer, AudioBufferMut, AudioInput, ConstantMask, EventCapacity, OutEvents,
    Process as Block, Processor,
};
use tutti_plugin_types::{ErrorKind, Ports, Setup};
use tutti_units::Losses;

use crate::process::{Cause, MAX_AUDIO_PORTS, Process, ProcessError};

/// An audio port as a block needs it: its channels, and whether the layout switched it on.
#[derive(Clone, Copy, Debug)]
struct Slot {
    channels: ChannelCount,
    active: bool,
}

/// The audio-thread half of a CLAP activation.
///
/// CLAP hands the plugin a buffer for every declared port, active or not ("shall be filled with 0 and the
/// constant_mask shall be set", `audio-ports-activation.h`), so the layer keeps zeros for the inactive inputs and
/// somewhere for the plugin to write for the inactive outputs.
pub(crate) struct Audio<F: Float> {
    processor: Processor,
    inputs: Vec<Slot>,
    outputs: Vec<Slot>,
    max_block: usize,
    /// Zeros, as long as the widest inactive input.
    silence: Vec<F>,
    /// One block's room for every inactive output.
    discarded: Vec<F>,
    /// Where the plugin's events go, sized at activation. CLAP puts events and parameter points in one list.
    out: OutEvents,
}

impl<F: Float> Audio<F> {
    /// Reserves what a block needs. An allocation that fails (a plugin that declares more channels than memory holds)
    /// is the error.
    pub(crate) fn new(
        processor: Processor,
        ports: &Ports,
        setup: &Setup,
    ) -> Result<Audio<F>, TryReserveError> {
        let slots = |declared: &[tutti_plugin_types::AudioPort], entries: &[Option<_>]| {
            declared
                .iter()
                .zip(entries)
                .map(|(port, entry)| Slot {
                    channels: port.channels.channels(),
                    active: entry.is_some(),
                })
                .collect::<Vec<_>>()
        };
        let inputs = slots(&ports.audio_inputs, setup.layout.inputs());
        let outputs = slots(&ports.audio_outputs, setup.layout.outputs());
        let max_block = setup.max_block.get();
        let off = |slots: &[Slot]| {
            slots
                .iter()
                .filter(|s| !s.active)
                .map(|s| s.channels.count())
                .collect::<Vec<_>>()
        };
        let widest = off(&inputs).into_iter().max().unwrap_or(0);
        let total = off(&outputs)
            .into_iter()
            .fold(0usize, usize::saturating_add);
        let capacity = setup.capacity;
        let events = usize::try_from(capacity.out_events.get())
            .unwrap_or(usize::MAX)
            .saturating_add(usize::try_from(capacity.out_points.get()).unwrap_or(usize::MAX));
        Ok(Audio {
            processor,
            silence: zeros(widest.saturating_mul(max_block))?,
            discarded: zeros(total.saturating_mul(max_block))?,
            inputs,
            outputs,
            max_block,
            out: OutEvents::with_capacity(EventCapacity::new(events, crate::convert::EVENT_BYTES)),
        })
    }

    /// One block: see [`Processor::process`](crate::Processor::process). Nothing here allocates.
    pub(crate) fn process(&mut self, block: Process<'_, '_, '_, F>) -> Result<usize, ProcessError> {
        let Audio {
            processor,
            inputs,
            outputs,
            max_block,
            silence,
            discarded,
            out,
        } = self;
        let frames = block.frames;
        let n = frames.get();
        if n > *max_block {
            return Err(too_long());
        }
        if block.audio_in.len() != inputs.iter().filter(|s| s.active).count() {
            return Err(wrong_inputs());
        }
        if block.audio_out.len() != outputs.iter().filter(|s| s.active).count() {
            return Err(wrong_outputs());
        }
        let mut given = block.audio_in.iter();
        let mut ins = ArrayVec::<AudioInput<'_, F>, MAX_AUDIO_PORTS>::new();
        for slot in inputs.iter() {
            let buffer = if slot.active {
                AudioBuffer::from(*given.next().ok_or_else(wrong_inputs)?)
            } else {
                let len = slot.channels.count() * n;
                let planes = Planes::new(&silence[..len], slot.channels).map_err(|_| no_room())?;
                AudioBuffer::from(planes)
                    .with_constant_mask(ConstantMask::first_n(slot.channels.count()))
            };
            ins.try_push(AudioInput::Buffer(buffer))
                .map_err(|_| no_room())?;
        }
        let mut given = block.audio_out.iter_mut();
        let mut spare = &mut discarded[..];
        let mut outs = ArrayVec::<AudioBufferMut<'_, F>, MAX_AUDIO_PORTS>::new();
        for slot in outputs.iter() {
            let planes = if slot.active {
                given.next().ok_or_else(wrong_outputs)?.reborrow()
            } else {
                let room = slot.channels.count() * *max_block;
                let (head, tail) = std::mem::take(&mut spare).split_at_mut(room);
                spare = tail;
                PlanesMut::new(&mut head[..slot.channels.count() * n], slot.channels)
                    .map_err(|_| no_room())?
            };
            outs.try_push(AudioBufferMut::from(planes))
                .map_err(|_| no_room())?;
        }
        let mut audio = processor
            .enter()
            .map_err(|e| failed(e, "process: the audio-thread role was not taken"))?;
        if !audio.is_processing() {
            audio
                .start_processing()
                .map_err(|e| failed(e, "process: processing did not start"))?;
        }
        let mut call = Block::<F>::new(frames)
            .audio_inputs(&ins)
            .audio_outputs(&mut outs)
            .out_events(out);
        if let Some(time) = block.steady_time {
            call = call.steady_time(time);
        }
        audio
            .process(call)
            .map_err(|e| failed(e, "process: the block was not processed"))?;
        drop(audio);
        Ok(out.len())
    }

    /// The events the binding's list refused, and the panics it caught on the audio side.
    pub(crate) fn counts(&self) -> (Losses, u64) {
        let counts = self.processor.counts();
        (counts.events_lost, counts.panics)
    }

    /// CLAP's `reset`.
    pub(crate) fn reset(&mut self) -> Result<(), ProcessError> {
        let mut audio = self
            .processor
            .enter()
            .map_err(|e| failed(e, "reset: the audio-thread role was not taken"))?;
        audio.reset();
        Ok(())
    }
}

/// `len` zeros, or the allocation error.
fn zeros<F: Float>(len: usize) -> Result<Vec<F>, TryReserveError> {
    let mut v = Vec::new();
    v.try_reserve_exact(len)?;
    v.resize(len, F::default());
    Ok(v)
}

fn failed(error: tutti_clap::Error, reason: &'static str) -> ProcessError {
    ProcessError::caused(
        crate::error_map::clap_kind(error.kind()),
        reason,
        Cause::Clap(error),
    )
}

fn too_long() -> ProcessError {
    ProcessError::new(
        ErrorKind::InvalidInput,
        "process: the block is longer than the activation's largest block",
    )
}

fn wrong_inputs() -> ProcessError {
    ProcessError::new(
        ErrorKind::InvalidInput,
        "process: the block does not have one view per active input port",
    )
}

fn wrong_outputs() -> ProcessError {
    ProcessError::new(
        ErrorKind::InvalidInput,
        "process: the block does not have one view per active output port",
    )
}

/// The room reserved at activation is exactly what the ports need, so this is not reached.
fn no_room() -> ProcessError {
    ProcessError::new(
        ErrorKind::InvalidInput,
        "process: a port's buffer does not fit what the activation reserved",
    )
}
