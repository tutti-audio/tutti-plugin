//! The CLAP audio path: the binding's processor and the list the plugin writes to. The binding gives an inactive port
//! its own silent buffers, so a block names the active ones.

use arrayvec::ArrayVec;
use tutti_buffers::Float;
use tutti_clap::{
    AudioBuffer, AudioBufferMut, AudioInput, EventCapacity, OutEvents, Process as Block, Processor,
};
use tutti_plugin_types::{ErrorKind, Setup};
use tutti_units::Losses;

use crate::clap::events_in;
use crate::clap::param_io::ParamIn;
use crate::input::BlockInput;
use crate::process::{Cause, MAX_AUDIO_PORTS, Process, ProcessError};
use crate::processor::ProcessorBinding;

/// The audio-thread half of a CLAP activation.
pub(crate) struct Audio {
    processor: Processor,
    active_inputs: usize,
    active_outputs: usize,
    max_block: usize,
    /// The parameter values on their way to the plugin, and the list the block's events are merged into.
    params: ParamIn,
    /// Where the plugin's events go, sized at activation. CLAP puts events and parameter points in one list.
    out: OutEvents,
}

impl Audio {
    pub(crate) fn new(processor: Processor, params: ParamIn, setup: &Setup) -> Audio {
        let active = |entries: &[Option<_>]| entries.iter().filter(|e| e.is_some()).count();
        let capacity = setup.capacity;
        let events = usize::try_from(capacity.out_events.get())
            .unwrap_or(usize::MAX)
            .saturating_add(usize::try_from(capacity.out_points.get()).unwrap_or(usize::MAX));
        Audio {
            processor,
            active_inputs: active(setup.layout.inputs()),
            active_outputs: active(setup.layout.outputs()),
            max_block: setup.max_block.get(),
            params,
            out: OutEvents::with_capacity(EventCapacity::new(events, crate::convert::EVENT_BYTES)),
        }
    }
}

impl<F: Float> ProcessorBinding<F> for Audio {
    /// One block: see [`Processor::process`](crate::Processor::process). Nothing here allocates.
    fn process(
        &mut self,
        block: Process<'_, '_, '_, F>,
        input: &mut BlockInput,
    ) -> Result<usize, ProcessError> {
        let frames = block.frames;
        if frames.get() > self.max_block {
            return Err(invalid(
                "process: the block is longer than the activation's largest block",
            ));
        }
        if block.audio_in.len() != self.active_inputs {
            return Err(invalid(
                "process: the block does not have one view per active input port",
            ));
        }
        if block.audio_out.len() != self.active_outputs {
            return Err(invalid(
                "process: the block does not have one view per active output port",
            ));
        }
        let mut ins = ArrayVec::<AudioInput<'_, F>, MAX_AUDIO_PORTS>::new();
        for planes in block.audio_in {
            ins.try_push(AudioInput::Buffer(AudioBuffer::from(*planes)))
                .map_err(|_| too_many())?;
        }
        let mut outs = ArrayVec::<AudioBufferMut<'_, F>, MAX_AUDIO_PORTS>::new();
        for planes in block.audio_out.iter_mut() {
            outs.try_push(AudioBufferMut::from(planes.reborrow()))
                .map_err(|_| too_many())?;
        }
        let mut audio = self
            .processor
            .enter()
            .map_err(|e| failed(e, "process: the audio-thread role was not taken"))?;
        let mut call = Block::<F>::new(frames)
            .audio_inputs(&ins)
            .audio_outputs(&mut outs)
            .out_events(&mut self.out);
        if let Some(time) = block.steady_time {
            call = call.steady_time(time);
        }
        let (events, delivered) = self.params.block(input, frames);
        if let Some(events) = events {
            call = call.in_events(events);
        }
        audio
            .start_processing()
            .map_err(|e| failed(e, "process: processing did not start"))?
            .process(call)
            .map_err(|e| failed(e, "process: the block was not processed"))?;
        drop(audio);
        self.params.delivered(delivered);
        let ends = events_in::end_notes(&self.out, input.note_table());
        Ok(self.out.len() - ends)
    }

    /// The events the binding's list refused, and the panics it caught on the audio side.
    fn counts(&self) -> (Losses, u64) {
        let counts = self.processor.counts();
        (counts.events_lost, counts.panics)
    }

    /// CLAP's `reset`.
    fn reset(&mut self) -> Result<(), ProcessError> {
        let mut audio = self
            .processor
            .enter()
            .map_err(|e| failed(e, "reset: the audio-thread role was not taken"))?;
        audio.reset();
        Ok(())
    }
}

fn failed(error: tutti_clap::Error, reason: &'static str) -> ProcessError {
    ProcessError::caused(
        crate::error_map::clap_kind(error.kind()),
        reason,
        Cause::Clap(error),
    )
}

fn invalid(reason: &'static str) -> ProcessError {
    ProcessError::new(ErrorKind::InvalidInput, reason)
}

/// The activation refuses a plugin with more ports than a block's list holds, so this is not reached.
fn too_many() -> ProcessError {
    invalid("process: more active ports than a block holds")
}
