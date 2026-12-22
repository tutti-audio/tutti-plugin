//! The VST 3 audio path: the binding's processor and the lists the plugin writes to. The binding gives an inactive bus
//! its own silent buffers, so a block names the active ones.

use arrayvec::ArrayVec;
use tutti_buffers::Float;
use tutti_plugin_types::{ErrorKind, Setup};
use tutti_units::Losses;
use tutti_vst3::{
    AudioBuffer, AudioBufferMut, AudioInput, ChangeCapacity, EventCapacity, OutChanges, OutEvents,
    Process as Block, Processor, Transport,
};

use crate::process::{Cause, MAX_AUDIO_PORTS, Process, ProcessError};
use crate::vst3::activate::PARAM_QUEUES;

/// The audio-thread half of a VST 3 activation.
pub(crate) struct Audio {
    processor: Processor,
    active_inputs: usize,
    active_outputs: usize,
    max_block: usize,
    /// Where the plugin's events and parameter points go: always passed, since some plugins break on a null list.
    events: OutEvents,
    changes: OutChanges,
}

impl Audio {
    pub(crate) fn new(processor: Processor, setup: &Setup) -> Audio {
        let active = |entries: &[Option<_>]| entries.iter().filter(|e| e.is_some()).count();
        let (events, points) = out_sizes(setup);
        Audio {
            processor,
            active_inputs: active(setup.layout.inputs()),
            active_outputs: active(setup.layout.outputs()),
            max_block: setup.max_block.get(),
            events: OutEvents::with_capacity(EventCapacity::new(
                events,
                crate::convert::EVENT_BYTES,
            )),
            changes: OutChanges::with_capacity(ChangeCapacity::new(PARAM_QUEUES, points)),
        }
    }

    /// One block: see [`Processor::process`](crate::Processor::process). Nothing here allocates.
    pub(crate) fn process<F: Float>(
        &mut self,
        block: Process<'_, '_, '_, F>,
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
        let mut transport = Transport::new();
        if let Some(time) = block.steady_time {
            let time = i64::try_from(time.get())
                .map_err(|_| invalid("process: the steady time does not fit VST 3's"))?;
            transport.continuous_time = Some(time);
        }
        let mut audio = self
            .processor
            .enter()
            .map_err(|e| failed(e, "process: the audio-thread role was not taken"))?;
        if !audio.is_processing() {
            audio
                .start_processing()
                .map_err(|e| failed(e, "process: processing did not start"))?;
        }
        audio
            .process(
                Block::<F>::new(frames)
                    .audio_inputs(&ins)
                    .audio_outputs(&mut outs)
                    .out_events(&mut self.events)
                    .out_changes(&mut self.changes)
                    .transport(&transport),
            )
            .map_err(|e| failed(e, "process: the block was not processed"))?;
        let points: usize = self.changes.iter().map(|(_, points)| points.len()).sum();
        Ok(self.events.len() + points)
    }

    /// The events and points the binding's lists refused, and the panics it caught on the audio side.
    pub(crate) fn counts(&self) -> (Losses, u64) {
        let counts = self.processor.counts();
        (counts.events_lost + counts.changes_lost, counts.panics)
    }

    /// VST 3 has no reset call: processing is stopped, and the next block starts it.
    pub(crate) fn reset(&mut self) -> Result<(), ProcessError> {
        let mut audio = self
            .processor
            .enter()
            .map_err(|e| failed(e, "reset: the audio-thread role was not taken"))?;
        if audio.is_processing() {
            audio
                .stop_processing()
                .map_err(|e| failed(e, "reset: processing did not stop"))?;
        }
        Ok(())
    }
}

/// The room for what a plugin writes in one block: `(events, points of one parameter)`. The binding's activation takes
/// one capacity for both directions and refuses what goes past it, so each is the larger of the two.
pub(crate) fn out_sizes(setup: &Setup) -> (usize, usize) {
    let capacity = setup.capacity;
    let size = |a: std::num::NonZeroU32, b: std::num::NonZeroU32| {
        usize::try_from(a.max(b).get()).unwrap_or(usize::MAX)
    };
    (
        size(capacity.events, capacity.out_events),
        size(capacity.points, capacity.out_points),
    )
}

fn failed(error: tutti_vst3::Error, reason: &'static str) -> ProcessError {
    ProcessError::caused(
        crate::error_map::vst3_kind(error.kind()),
        reason,
        Cause::Vst3(error),
    )
}

fn invalid(reason: &'static str) -> ProcessError {
    ProcessError::new(ErrorKind::InvalidInput, reason)
}

/// The activation refuses a plugin with more ports than a block's list holds, so this is not reached.
fn too_many() -> ProcessError {
    invalid("process: more active ports than a block holds")
}
