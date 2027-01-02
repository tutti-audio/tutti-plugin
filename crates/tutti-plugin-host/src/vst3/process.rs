//! The VST 3 audio path: the binding's processor and the lists the plugin writes to. The binding
//! gives an inactive bus its own silent buffers, so a block names the active ones.

use std::any::Any;
use std::mem;

use arrayvec::ArrayVec;
use tutti_buffers::Float;
use tutti_plugin_types::MAX_AUDIO_PORTS;
use tutti_plugin_types::turn_table::TurnTable;
use tutti_plugin_types::{ErrorKind, Output, ParamId, Process, ProcessStatus, Setup};
use tutti_units::{Losses, Normalized};
use tutti_vst3::tutti_events::{Events, Timed};
use tutti_vst3::{
    Active, AudioBufferMut, AudioInput, AudioThread, Event, OutChanges, OutEvents, ParamQueue,
    Plugin, Process as Block, Processor,
};

use crate::input::{BlockInput, emptied};
use crate::processor::ProcessorBinding;
use crate::vst3::activate::output_capacity;
use crate::vst3::events_in;
use crate::vst3::events_out;
use crate::vst3::param_io::{PARAM_QUEUES, ProcessorParams};
use crate::vst3::transport;
use tutti_plugin_types::ProcessError;

/// The audio-thread half of a VST 3 activation.
pub(crate) struct Vst3ProcessorBinding {
    processor: Processor,
    active_inputs: usize,
    active_outputs: usize,
    max_block: usize,
    /// The parameter values on their way to the plugin.
    params: ProcessorParams,
    /// The list the block's events are written to, empty between blocks and with room for the most
    /// one carries.
    list: Vec<Timed<Event<'static>>>,
    /// The list of the block's parameter queues, empty between blocks and with room for
    /// [`PARAM_QUEUES`].
    queues: Vec<ParamQueue<'static>>,
    /// Where the plugin's events and parameter changes go: always passed, since some plugins break
    /// on a null list.
    events: OutEvents,
    changes: OutChanges,
}

impl Vst3ProcessorBinding {
    /// `input_events` is the most events one block gives the plugin.
    pub(crate) fn new(
        processor: Processor,
        params: ProcessorParams,
        input_events: usize,
        setup: &Setup,
    ) -> Vst3ProcessorBinding {
        let active = |entries: &[Option<_>]| entries.iter().filter(|e| e.is_some()).count();
        let output = output_capacity(setup);
        Vst3ProcessorBinding {
            processor,
            active_inputs: active(setup.layout.inputs()),
            active_outputs: active(setup.layout.outputs()),
            max_block: setup.max_block.get(),
            params,
            list: Vec::with_capacity(input_events),
            queues: Vec::with_capacity(PARAM_QUEUES),
            events: OutEvents::with_capacity(output.events),
            changes: OutChanges::with_capacity(output.changes),
        }
    }
}

/// What a flush uses of the binding beside its processor, which the caller has entered.
struct FlushedValues<'a> {
    params: &'a mut ProcessorParams,
    queues: &'a mut Vec<ParamQueue<'static>>,
    changes: &'a mut OutChanges,
    events: &'a OutEvents,
}

impl FlushedValues<'_> {
    fn flush(
        &mut self,
        audio: &mut AudioThread<'_>,
        input: &mut BlockInput,
        output: &mut Output,
    ) -> Result<(), ProcessError> {
        let was_processing = audio.is_processing();
        let mut queues: Vec<ParamQueue<'_>> = mem::take(self.queues);
        let delivered = self.params.flush(input.params.most_values(), &mut queues);
        let result = audio
            .start_processing()
            .map_err(|e| failed(e, "flush: processing did not start"))
            .and_then(|mut processing| {
                processing
                    .flush(&queues, self.changes)
                    .map_err(|e| failed(e, "flush: the parameters were not flushed"))
            });
        *self.queues = emptied(queues);
        if result.is_ok() {
            self.params.delivered(delivered, &[], 0);
            self.params.follow(self.changes);
            events_out::take_params(self.changes, self.params, output);
        }
        // Stopped after what the call did is recorded, so that a refused stop loses none of it.
        let stopped = if was_processing {
            Ok(())
        } else {
            audio
                .stop_processing()
                .map_err(|e| failed(e, "flush: processing did not stop"))
        };
        result.and(stopped)
    }
}

impl<F: Float> ProcessorBinding<F> for Vst3ProcessorBinding {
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
        let transport = block.transport.map(|at| transport::transport(&at));
        let mut list: Vec<Timed<Event<'_>>> = mem::take(&mut self.list);
        events_in::events(input, &mut list);
        let mut queues: Vec<ParamQueue<'_>> = mem::take(&mut self.queues);
        let delivered = self.params.block(input, &mut queues);
        let mut call = Block::<F>::new(frames)
            .audio_inputs(&ins)
            .audio_outputs(&mut outs)
            .out_events(&mut self.events)
            .out_changes(&mut self.changes)
            .in_changes(&queues);
        // Every offset is inside the block, and they are in order (`BlockInput::begin`).
        if let Some(events) = (!list.is_empty())
            .then(|| Events::new(&list, frames).ok())
            .flatten()
        {
            call = call.in_events(events);
        }
        if let Some(time) = block.steady_time {
            call = call.steady_time(time);
        }
        if let Some(transport) = &transport {
            call = call.transport(transport);
        }
        let result = audio
            .start_processing()
            .map_err(|e| failed(e, "process: processing did not start"))
            .and_then(|mut processing| {
                processing
                    .process(call)
                    .map(drop)
                    .map_err(|e| failed(e, "process: the block was not processed"))
            });
        // The lists are kept whether or not the block ran.
        self.queues = emptied(queues);
        self.list = emptied(list);
        result?;
        self.params
            .delivered(delivered, input.params.changes(), input.params.turn);
        self.params.follow(&self.changes);
        events_out::take(&self.events, &self.changes, &self.params, output);
        // `IAudioProcessor::process` answers only whether the block ran.
        Ok(None)
    }

    /// The binding's flush, with processing on for the call: see
    /// [`Processor::flush`](crate::Processor::flush). Nothing here allocates.
    fn flush(&mut self, input: &mut BlockInput, output: &mut Output) -> Result<(), ProcessError> {
        let mut audio = self
            .processor
            .enter()
            .map_err(|e| failed(e, "flush: the audio-thread role was not taken"))?;
        let mut values = FlushedValues {
            params: &mut self.params,
            queues: &mut self.queues,
            changes: &mut self.changes,
            events: &self.events,
        };
        values.flush(&mut audio, input, output)
    }

    /// VST 3 has `process` only for an active component, so this is the last moment. The call is
    /// one of the processing thread's made on the plugin's own thread, which is allowed here:
    /// the [`Processor`](crate::Processor) is back from the app, so nothing else processes, and
    /// the audio-thread role is taken with `enter_on_main_thread`. It is between
    /// `setProcessing(true)` and `(false)` as every flush is, and the deactivation makes no
    /// `process` after it.
    fn flush_at_deactivation(
        &mut self,
        plugin: &mut dyn Any,
        input: &mut BlockInput,
        output: &mut Output,
    ) -> Result<(), ProcessError> {
        let Some(plugin) = plugin.downcast_mut::<Plugin<Active>>() else {
            return Ok(());
        };
        let (mut audio, _) = plugin
            .enter_on_main_thread(&mut self.processor)
            .map_err(|e| failed(e, "deactivate: the audio-thread role was not taken"))?;
        let mut values = FlushedValues {
            params: &mut self.params,
            queues: &mut self.queues,
            changes: &mut self.changes,
            events: &self.events,
        };
        values.flush(&mut audio, input, output)
    }

    /// The events and parameter changes the binding's lists refused, and the panics it caught on
    /// the audio side.
    fn counts(&self) -> (Losses, u64) {
        let counts = self.processor.counts();
        (counts.events_lost + counts.changes_lost, counts.panics)
    }

    fn in_gesture(&self, id: ParamId) -> bool {
        self.params.in_gesture(id)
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

    /// The binding's reset: processing stops and starts again, when the plugin is processing.
    fn take_for_controller(&mut self) -> bool {
        self.params.take_told()
    }

    fn reset(&mut self) -> Result<(), ProcessError> {
        let mut audio = self
            .processor
            .enter()
            .map_err(|e| failed(e, "reset: the audio-thread role was not taken"))?;
        audio
            .reset()
            .map_err(|e| failed(e, "reset: processing did not stop and start again"))
    }
}

fn failed(error: tutti_vst3::Error, reason: &'static str) -> ProcessError {
    let kind = crate::vst3::error_map::vst3_kind(error.kind());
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
