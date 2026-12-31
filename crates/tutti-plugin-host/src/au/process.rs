//! An Audio Unit's block.

use arrayvec::ArrayVec;
use tutti_au::tutti_events::{Events, Timed};
use tutti_au::tutti_ump::sysex7::Packet as SysEx7;
use tutti_au::{AudioBufferMut, Event, OutEvents, Process as Block, Processor};
use tutti_buffers::{ChannelCount, Planes, PlanesMut};
use tutti_midi_receiver::ChannelSettings;
use tutti_plugin_types::turn_table::TurnTable;
use tutti_plugin_types::{
    ErrorKind, Layout, MAX_AUDIO_PORTS, Output, ParamId, Ports, Process, ProcessError,
    ProcessStatus, Setup,
};
use tutti_units::{Frame, Losses, Normalized, SampleRate, Semitones};

use crate::au::error_map::au_kind;
use crate::au::events_in::Sender;
use crate::au::param_io::ProcessorParams;
use crate::au::transport::{self, Follower};
use crate::input::BlockInput;
use crate::midi_out::Receiver;
use crate::processor::ProcessorBinding;

/// How far a full pitch bend of one note a unit sends moves it until the unit says otherwise.
const BEND_RANGE: Semitones = ChannelSettings::DEFAULT.per_note_pitch_bend_sensitivity();

/// The packets that `bytes` of System Exclusive messages take, beside one per message.
pub(crate) fn sysex_packets(bytes: usize) -> usize {
    bytes.div_ceil(SysEx7::CAPACITY)
}

pub(crate) struct AuProcessorBinding {
    processor: Processor,
    params: ProcessorParams,
    events_in: Sender,
    /// The buses that are on have a channel map.
    layout: Layout,
    max_block: usize,
    rate: SampleRate,
    /// The time of the next block, for an app that gives none.
    next: Frame,
    transport: Follower,
    list: Vec<Timed<Event>>,
    sent: OutEvents,
    receiver: Receiver,
}

impl AuProcessorBinding {
    /// `input_events` is the most events and values of a block, as packets.
    pub(crate) fn new(
        processor: Processor,
        params: ProcessorParams,
        input_events: usize,
        ports: &Ports,
        setup: &Setup,
    ) -> AuProcessorBinding {
        let capacity = setup.capacity;
        let midi_outputs = ports.event_outputs.len();
        let room = |n: std::num::NonZeroU32| usize::try_from(n.get()).unwrap_or(usize::MAX);
        let sysex_bytes = room(capacity.out_sysex_bytes);
        let packets = room(capacity.out_events).saturating_add(sysex_packets(sysex_bytes));
        AuProcessorBinding {
            processor,
            params,
            events_in: Sender::new(ports.event_inputs.len()),
            layout: setup.layout.clone(),
            max_block: setup.max_block.get(),
            rate: setup.sample_rate,
            next: Frame::ZERO,
            transport: Follower::default(),
            list: Vec::with_capacity(input_events),
            sent: OutEvents::with_capacity(if midi_outputs == 0 { 0 } else { packets }),
            receiver: Receiver::new(midi_outputs, sysex_bytes, BEND_RANGE),
        }
    }
}

/// One view per port, those of the ports that are off with no channels. `views` has one per port
/// that is on.
fn per_port<T, V>(
    entries: &[Option<T>],
    views: impl ExactSizeIterator<Item = V>,
    off: impl Fn() -> V,
    unequal: &'static str,
) -> Result<ArrayVec<V, MAX_AUDIO_PORTS>, ProcessError> {
    if views.len() != entries.iter().flatten().count() {
        return Err(invalid(unequal));
    }
    let mut views = views;
    let mut ports = ArrayVec::new();
    for entry in entries {
        let view = entry.as_ref().and_then(|_| views.next());
        ports
            .try_push(view.unwrap_or_else(&off))
            .map_err(|_| invalid("process: more ports than a block holds"))?;
    }
    Ok(ports)
}

impl ProcessorBinding<f32> for AuProcessorBinding {
    fn process(
        &mut self,
        block: Process<'_, '_, '_, f32>,
        input: &mut BlockInput,
        output: &mut Output,
    ) -> Result<ProcessStatus, ProcessError> {
        let frames = block.frames;
        if frames.get() > self.max_block {
            return Err(invalid(
                "process: the block is longer than the activation's largest block",
            ));
        }
        let ins = per_port(
            self.layout.inputs(),
            block.audio_in.iter().copied(),
            || Planes::new(&[], ChannelCount::EMPTY).expect("no samples are no channels"),
            "process: the block does not have one view per active input port",
        )?;
        let mut outs = per_port(
            self.layout.outputs(),
            block
                .audio_out
                .iter_mut()
                .map(|planes| AudioBufferMut::from(planes.reborrow())),
            || {
                let none = PlanesMut::new(&mut [], ChannelCount::EMPTY);
                AudioBufferMut::from(none.expect("no samples are no channels"))
            },
            "process: the block does not have one view per active output port",
        )?;
        let musical_context = match &block.transport {
            Some(at) => transport::musical_context(at, self.rate)?,
            None => None,
        };
        let sample_time = block.steady_time.unwrap_or(self.next);
        self.next = sample_time + frames;
        self.list.clear();
        let discarded = self.events_in.losses();
        let listed = self
            .params
            .block(input, &mut self.events_in, &mut self.list);
        let midi_lost = self.processor.midi_lost();
        // Every offset is inside the block, and they are in order (`BlockInput::begin`).
        let events = Events::new(&self.list, frames)
            .map_err(|_| invalid("process: the events are not of this block"))?;
        let mut call = Block::new(frames, sample_time)
            .audio_inputs(&ins)
            .audio_outputs(&mut outs)
            .in_events(events)
            .out_events(&mut self.sent);
        if let Some(context) = musical_context {
            call = call.musical_context(context);
        }
        if let Some(at) = &block.transport {
            call = call.transport_state(self.transport.state(at, frames));
        }
        self.processor
            .process(call)
            .map_err(|e| failed(e, "process: the block was not processed"))?;
        self.params
            .delivered(listed.values, input.params.changes(), input.params.turn);
        // Counted once the block ran: of one that failed, every event is lost.
        input.drop_events(listed.events_lost);
        input.drop_events(self.processor.midi_lost().saturating_sub(midi_lost));
        input.drop_events(self.events_in.losses().saturating_sub(discarded));
        let sent = self.sent.events();
        let packets = sent
            .iter()
            .map(|timed| Timed::new(timed.offset, (timed.value.cable, timed.value.packet)));
        self.receiver.take(packets, self.sent.losses(), output);
        // The render call answers only whether the block ran.
        Ok(ProcessStatus::Continue)
    }

    /// A unit takes a scheduled value only when it renders: the values wait for the next block.
    fn flush(&mut self, _: &mut BlockInput, _: &mut Output) -> Result<(), ProcessError> {
        Ok(())
    }

    fn counts(&self) -> (Losses, u64) {
        (self.receiver.losses(), 0)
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

    fn take_for_controller(&mut self) -> bool {
        false
    }

    fn reset(&mut self) -> Result<(), ProcessError> {
        self.processor
            .reset()
            .map_err(|e| failed(e, "reset: the plugin was not reset"))
    }
}

fn failed(error: tutti_au::Error, reason: &'static str) -> ProcessError {
    ProcessError::new(au_kind(error.kind()), reason).with_source(error)
}

fn invalid(reason: &'static str) -> ProcessError {
    ProcessError::new(ErrorKind::InvalidInput, reason)
}
