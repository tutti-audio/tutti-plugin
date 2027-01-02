//! The CLAP audio path: the binding's processor and the list the plugin writes to. The binding
//! gives an inactive port its own silent buffers, so a block names the active ones.

use std::mem;

use arrayvec::ArrayVec;
use tutti_buffers::Float;
use tutti_clap::tutti_events::{Events, Timed};
use tutti_clap::{
    AudioBufferMut, AudioInput, Event, EventCapacity, OutEvents, Process as Block, Processor,
};
use tutti_plugin_types::MAX_AUDIO_PORTS;
use tutti_plugin_types::turn_table::TurnTable;
use tutti_plugin_types::{ErrorKind, Output, ParamId, Process, ProcessStatus, Setup};
use tutti_units::{Losses, Normalized, SampleRate, Samples};

use crate::clap::events_out;
use crate::clap::param_io::ProcessorParams;
use crate::clap::transport;
use crate::input::{BlockInput, emptied};
use crate::processor::ProcessorBinding;
use tutti_plugin_types::ProcessError;

/// The frames a flush's lists are made for. A flush has none, and the binding takes an event before
/// its list's last frame: one frame is room for offset 0 alone.
pub(super) const FLUSH_FRAMES: Samples = Samples::new(1);

/// The audio-thread half of a CLAP activation.
pub(crate) struct ClapProcessorBinding {
    processor: Processor,
    active_inputs: usize,
    active_outputs: usize,
    max_block: usize,
    sample_rate: SampleRate,
    /// The parameter values on their way to the plugin.
    params: ProcessorParams,
    /// The list a block's input is merged into, empty between blocks and with room for the most one
    /// carries.
    list: Vec<Timed<Event<'static>>>,
    /// Where the plugin's events go, sized at activation. CLAP puts events and parameter values in
    /// one list.
    out: OutEvents,
}

impl ClapProcessorBinding {
    /// `input_events` is the most events one block's input list carries.
    pub(crate) fn new(
        processor: Processor,
        params: ProcessorParams,
        input_events: usize,
        setup: &Setup,
    ) -> ClapProcessorBinding {
        let active = |entries: &[Option<_>]| entries.iter().filter(|e| e.is_some()).count();
        let capacity = setup.capacity;
        let events = usize::try_from(capacity.out_events.get())
            .unwrap_or(usize::MAX)
            .saturating_add(
                usize::try_from(capacity.out_param_changes.get()).unwrap_or(usize::MAX),
            );
        let bytes = usize::try_from(capacity.out_sysex_bytes.get()).unwrap_or(usize::MAX);
        ClapProcessorBinding {
            processor,
            active_inputs: active(setup.layout.inputs()),
            active_outputs: active(setup.layout.outputs()),
            max_block: setup.max_block.get(),
            sample_rate: setup.sample_rate,
            params,
            list: Vec::with_capacity(input_events),
            out: OutEvents::with_capacity(EventCapacity::new(events, bytes)),
        }
    }
}

impl<F: Float> ProcessorBinding<F> for ClapProcessorBinding {
    /// One block: see [`Processor::process`](crate::Processor::process). Nothing here allocates.
    fn process(
        &mut self,
        block: Process<'_, '_, '_, F>,
        input: &mut BlockInput,
        output: &mut Output,
    ) -> Result<Option<ProcessStatus>, ProcessError> {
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
        let transport = block
            .transport
            .map(|at| transport::transport(&at, self.sample_rate))
            .transpose()?;
        let mut ins = ArrayVec::<AudioInput<'_, F>, MAX_AUDIO_PORTS>::new();
        for planes in block.audio_in {
            ins.try_push(AudioInput::from(*planes))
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
        // A call the binding refuses before the plugin runs leaves the list as it was, and it is read after a failed
        // block too.
        self.out.clear();
        let mut call = Block::<F>::new(frames)
            .audio_inputs(&ins)
            .audio_outputs(&mut outs)
            .out_events(&mut self.out);
        if let Some(time) = block.steady_time {
            call = call.steady_time(time);
        }
        if let Some(transport) = &transport {
            call = call.transport(transport);
        }
        let mut list: Vec<Timed<Event<'_>>> = mem::take(&mut self.list);
        let delivered = self.params.block(input, &mut list);
        // Every offset is inside the block (`BlockInput::begin` checked the pushed ones, and 0 is inside every block
        // the binding takes), and they are in order.
        if let Some(events) = (!list.is_empty())
            .then(|| Events::new(&list, frames).ok())
            .flatten()
        {
            call = call.in_events(events);
        }
        let result = audio
            .start_processing()
            .map_err(|e| failed(e, "process: processing did not start"))
            .and_then(|mut processing| {
                processing
                    .process(call)
                    .map_err(|e| failed(e, "process: the block was not processed"))
            });
        drop(audio);
        // The list is kept whether or not the block ran.
        self.list = emptied(list);
        let answer = match result {
            Ok(answer) => answer,
            Err(error) => {
                events_out::take_edits(&self.out, &mut self.params, output);
                return Err(error);
            }
        };
        self.params
            .delivered(delivered, input.params.changes(), input.params.turn);
        events_out::take(&self.out, &mut self.params, input.note_table(), output);
        Ok(Some(status(answer)))
    }

    /// CLAP's `params.flush`: see [`Processor::flush`](crate::Processor::flush). Nothing here
    /// allocates.
    fn flush(&mut self, input: &mut BlockInput, output: &mut Output) -> Result<(), ProcessError> {
        let mut audio = self
            .processor
            .enter()
            .map_err(|e| failed(e, "flush: the audio-thread role was not taken"))?;
        // A plugin without `clap.params` declared no parameter, so nothing waits for it.
        let Some(mut params) = audio.params() else {
            return Ok(());
        };
        let delivered = self
            .params
            .flush(input.params.most_values(), &mut self.list);
        self.out.clear();
        let result = Events::new(&self.list, FLUSH_FRAMES)
            .map_err(|_| ProcessError::new(ErrorKind::Refused, "flush: the values were not listed"))
            .and_then(|events| {
                params
                    .flush(events, &mut self.out)
                    .map_err(|e| failed(e, "flush: the parameters were not flushed"))
            });
        drop(audio);
        self.list.clear();
        result?;
        self.params.delivered(delivered, &[], 0);
        events_out::take(&self.out, &mut self.params, input.note_table(), output);
        Ok(())
    }

    /// The events the binding's list refused, and the panics it caught on the audio side.
    fn counts(&self) -> (Losses, u64) {
        let counts = self.processor.counts();
        (counts.events_lost, counts.panics)
    }

    fn in_gesture(&self, id: ParamId) -> bool {
        self.params
            .slot(id)
            .is_some_and(|slot| self.params.edits.open(slot))
    }

    fn take_for_controller(&mut self) -> bool {
        self.params.edits.take_written()
    }

    fn take_gestures(&mut self, changed: &mut dyn FnMut(ParamId, u32, bool)) {
        self.params.take_gestures(changed);
    }

    fn share(&mut self, turn_table: &TurnTable) {
        self.params.share(turn_table);
    }

    fn set(&mut self, slot: usize, value: Normalized, turn: u64) {
        self.params.put(slot, value, turn);
    }

    fn untaken_values(&mut self) -> Vec<(ParamId, Normalized)> {
        self.params.untaken_values()
    }

    fn has_pending_values(&mut self) -> bool {
        self.params.has_pending_values()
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

fn status(status: tutti_clap::ProcessStatus) -> ProcessStatus {
    use tutti_clap::ProcessStatus as Clap;
    match status {
        Clap::ContinueIfNotQuiet => ProcessStatus::ContinueIfNotQuiet,
        Clap::Tail => ProcessStatus::Tail,
        Clap::Sleep => ProcessStatus::Sleep,
        // `Continue`, and one added since: processing on is never wrong.
        _ => ProcessStatus::Continue,
    }
}

fn failed(error: tutti_clap::Error, reason: &'static str) -> ProcessError {
    let kind = crate::clap::error_map::clap_kind(error.kind());
    if kind == ErrorKind::WrongThread {
        return ProcessError::new(kind, reason)
            .with_source("the plugin was loaded on this thread: use its processor on another");
    }
    ProcessError::new(kind, reason).with_source(error)
}

fn invalid(reason: &'static str) -> ProcessError {
    ProcessError::new(ErrorKind::InvalidInput, reason)
}

/// The activation refuses a plugin with more ports than a block's list holds, so this is not
/// reached.
fn too_many() -> ProcessError {
    invalid("process: more active ports than a block holds")
}
