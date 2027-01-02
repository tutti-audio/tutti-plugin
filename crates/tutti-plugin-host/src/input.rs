//! What the app gives a block beside its audio: the events and parameter changes pushed to a
//! processor, checked at the push and kept until the next block takes them.
//!
//! Every list here is sized at activation from [`Capacity`](crate::Capacity) and never grows: a
//! push past it is refused. Nothing here allocates, frees, locks or waits.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tutti_events::Timed;
use tutti_midi1::channel_voice::Message;
use tutti_plugin_types::MAX_SYSEX_BYTES;
use tutti_plugin_types::{
    Accepts, Event, ParamAccepts, ParamChange, ParamModulation, PortAccepts, PushError,
    PushErrorKind, Setup, check_place,
};
use tutti_units::{Bipolar, Losses, Normalized, RoundFrom, Samples};

use crate::note_table::{BlockEvent, Note, NoteTable};
use crate::pedals::Pedals;

/// The controllers of one channel that can be mapped to parameters: MIDI's 128, then the channel
/// pressure and the pitch bend.
pub(crate) const CONTROLLERS: usize = 130;
/// The channel pressure's place among the [`CONTROLLERS`].
pub(crate) const CHANNEL_PRESSURE: usize = 128;
/// The pitch bend's place among the [`CONTROLLERS`].
pub(crate) const PITCH_BEND: usize = 129;

/// The parameter each controller of each channel of one port changes, by slot.
///
/// A clone is the same map: the main thread replaces what the audio thread reads. A controller is
/// one atomic that stands for itself, so a read needs no order with any other.
#[derive(Debug, Clone)]
pub(crate) struct ControllerMap(Arc<[AtomicUsize]>);

/// The slot of a controller mapped to nothing.
const NOT_MAPPED: usize = usize::MAX;

impl ControllerMap {
    /// A map of `channels` channels with no controller mapped.
    pub(crate) fn new(channels: usize) -> ControllerMap {
        ControllerMap(
            (0..channels * CONTROLLERS)
                .map(|_| AtomicUsize::new(NOT_MAPPED))
                .collect(),
        )
    }

    /// The channels the map has.
    pub(crate) fn channels(&self) -> usize {
        self.0.len() / CONTROLLERS
    }

    /// Makes this map, and so every clone of it, the same as `new`, which has as many channels.
    pub(crate) fn replace(&self, new: &ControllerMap) {
        for (place, slot) in self.0.iter().zip(&*new.0) {
            place.store(slot.load(Ordering::Relaxed), Ordering::Relaxed);
        }
    }

    /// Maps `controller` of `channel` to the parameter in `slot`. A controller that is mapped
    /// already keeps its parameter, and a channel or controller the map does not have is none.
    pub(crate) fn assign(&self, channel: usize, controller: usize, slot: usize) {
        if controller < CONTROLLERS
            && let Some(place) = self.0.get(channel * CONTROLLERS + controller)
            && place.load(Ordering::Relaxed) == NOT_MAPPED
        {
            place.store(slot, Ordering::Relaxed);
        }
    }

    pub(crate) fn slot(&self, channel: usize, controller: usize) -> Option<usize> {
        if controller >= CONTROLLERS {
            return None;
        }
        let slot = self
            .0
            .get(channel * CONTROLLERS + controller)?
            .load(Ordering::Relaxed);
        (slot != NOT_MAPPED).then_some(slot)
    }
}

/// The controller `message` is of, and the value it gives it; `None` for a message of no
/// controller.
fn controller_value(message: Message) -> Option<(usize, Normalized)> {
    match message {
        Message::ControlChange { controller, value } => {
            Some((usize::from(controller.get()), Normalized::round_from(value)))
        }
        Message::ChannelPressure(pressure) => {
            Some((CHANNEL_PRESSURE, Normalized::round_from(pressure)))
        }
        Message::PitchBend(bend) => Some((PITCH_BEND, Normalized::round_from(bend))),
        _ => None,
    }
}

/// One event input port, as read at activation.
#[derive(Debug, Clone)]
pub(crate) struct NotePort {
    pub(crate) accepts: PortAccepts,
    /// Whether its notes go as MIDI messages, which carry no id (a CLAP port that takes MIDI
    /// alone).
    pub(crate) notes_as_midi: bool,
    /// The parameter each controller changes, for a port that takes
    /// [`MidiAccepts::Mapped`](tutti_plugin_types::MidiAccepts::Mapped).
    pub(crate) map: Option<ControllerMap>,
}

/// What a change of a parameter came from. At one offset the plugin is given them in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Source {
    /// A pedal lifted because the notes ended, before anything pushed.
    Lift,
    /// A MIDI message pushed as an event.
    Controller,
    /// A change pushed by name.
    Change,
}

/// One parameter change of a block.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ValueChange {
    pub(crate) slot: usize,
    pub(crate) value: Normalized,
    source: Source,
    /// Its place among the block's parameter changes as they were pushed.
    pushed: usize,
}

/// What a pushed event is to the block.
enum Input {
    Event(BlockEvent),
    /// A change of the parameter in `slot`.
    Change {
        slot: usize,
        value: Normalized,
    },
}

/// Which parameters a block's changes are of, by slot.
struct ChangedParams {
    changed: Box<[bool]>,
    len: usize,
}

impl ChangedParams {
    fn new(params: usize) -> ChangedParams {
        ChangedParams {
            changed: vec![false; params].into_boxed_slice(),
            len: 0,
        }
    }

    fn contains(&self, slot: usize) -> bool {
        self.changed[slot]
    }

    fn insert(&mut self, slot: usize) {
        if !self.changed[slot] {
            self.changed[slot] = true;
            self.len += 1;
        }
    }

    fn remove(&mut self, slot: usize) {
        if self.changed[slot] {
            self.changed[slot] = false;
            self.len -= 1;
        }
    }
}

/// The parameter changes and modulations of one block.
pub(crate) struct BlockParams {
    /// The pushed parameter changes and those of the pushed controllers, in the order pushed until
    /// [`BlockInput::begin`] puts them in offset order. Never longer than `most`.
    changes: Vec<Timed<ValueChange>>,
    /// The pushed modulations, each a slot and an amount, in offset order.
    modulations: Vec<Timed<(usize, Bipolar)>>,
    /// The most changes and modulations together.
    most: usize,
    /// The offset of the last change pushed by name.
    last_change: Option<Samples>,
    /// The offset of the last modulation pushed.
    last_modulation: Option<Samples>,
    /// How many of `changes` are of pushed controllers.
    controllers: usize,
    changed: ChangedParams,
    /// The turn of this block's pushed changes, set when there are any.
    pub(crate) turn: u64,
}

impl BlockParams {
    /// Lists of `most` values of a plugin with `params` parameters.
    fn new(most: usize, params: usize) -> BlockParams {
        BlockParams {
            changes: Vec::with_capacity(most),
            modulations: Vec::with_capacity(most),
            most,
            turn: 0,
            last_change: None,
            last_modulation: None,
            controllers: 0,
            changed: ChangedParams::new(params),
        }
    }

    /// Whether there is room for a change of the parameter in `slot`, when changes are of
    /// `most_changed` parameters at the most.
    fn change_room(&self, slot: usize, most_changed: usize) -> bool {
        self.value_room() > 0 && (self.changed.contains(slot) || self.changed.len < most_changed)
    }

    /// Appends a parameter change the block has room for.
    fn add_change(&mut self, offset: Samples, slot: usize, value: Normalized, source: Source) {
        self.changed.insert(slot);
        let change = ValueChange {
            slot,
            value,
            source,
            pushed: self.changes.len(),
        };
        self.changes.push(Timed::new(offset, change));
    }

    /// Puts the changes in offset order: those of the controllers and those by name are each in
    /// order and not with one another. The key is unique, and an unstable sort allocates nothing.
    fn sort(&mut self) {
        if self.controllers > 0 || self.lifts() > 0 {
            self.changes
                .sort_unstable_by_key(|t| (t.offset, t.value.source, t.value.pushed));
        }
    }

    /// How many of the changes lift a pedal.
    fn lifts(&self) -> usize {
        let lift = |change: &&Timed<ValueChange>| change.value.source == Source::Lift;
        self.changes.iter().filter(lift).count()
    }

    /// Forgets the changes pushed by name, and keeps those of controllers. Returns how many it
    /// forgot.
    pub(crate) fn drop_named_changes(&mut self) -> usize {
        let before = self.changes.len();
        for change in &self.changes {
            self.changed.remove(change.value.slot);
        }
        self.changes
            .retain(|change| change.value.source != Source::Change);
        for change in &self.changes {
            self.changed.insert(change.value.slot);
        }
        before - self.changes.len()
    }

    fn clear(&mut self) {
        for change in &self.changes {
            self.changed.remove(change.value.slot);
        }
        self.controllers = 0;
        self.last_change = None;
        self.last_modulation = None;
        self.changes.clear();
        self.modulations.clear();
    }

    /// The block's parameter changes, those of its controllers among them, in offset order after
    /// [`BlockInput::begin`].
    pub(crate) fn changes(&self) -> &[Timed<ValueChange>] {
        &self.changes
    }

    /// The block's parameter modulations, each a slot and an amount, in offset order.
    pub(crate) fn modulations(&self) -> &[Timed<(usize, Bipolar)>] {
        &self.modulations
    }

    /// How many parameter values the block has room for beside the parameter changes and
    /// modulations it has.
    pub(crate) fn value_room(&self) -> usize {
        self.most - self.changes.len() - self.modulations.len()
    }

    /// How many parameter values a call with none of the pushed changes has room for: a flush's.
    pub(crate) fn most_values(&self) -> usize {
        self.most
    }

    /// Whether a pushed change is of the parameter in `slot`.
    pub(crate) fn is_changed(&self, slot: usize) -> bool {
        self.changed.contains(slot)
    }

    /// How many parameters the pushed changes are of.
    pub(crate) fn changed_len(&self) -> usize {
        self.changed.len
    }
}

/// What of a processor's input was lost or given otherwise than pushed, in all.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct InputCounts {
    /// The events that did not reach the plugin.
    pub(crate) events_lost: Losses,
    /// The parameter changes and modulations that did not reach the plugin.
    pub(crate) params_lost: Losses,
    /// The note-ons the plugin was given with the note table full.
    pub(crate) untracked_notes: u64,
    /// The note events the plugin was given as MIDI.
    pub(crate) notes_as_midi: u64,
}

/// The events and parameter changes of one block, and the active-note table they pass through.
pub(crate) struct BlockInput {
    max_block: usize,
    accepts: Accepts,
    /// For each event input, whether its notes go as MIDI messages, and its mapped controllers.
    notes_as_midi_ports: Box<[bool]>,
    maps: Box<[Option<ControllerMap>]>,
    /// The pushed events, in offset order. Never longer than `most_events`.
    pushed: Vec<Timed<BlockEvent>>,
    most_events: usize,
    /// The places for Note Offs beyond `most_events`.
    reserved: usize,
    /// The offset of the last event taken, whether it is in `pushed` or in `param_changes`.
    last_event: Option<Samples>,
    pub(crate) params: BlockParams,
    table: NoteTable,
    pedals: Pedals,
    /// The pushed system exclusive bytes, one message after another. Never longer than
    /// [`MAX_SYSEX_BYTES`].
    bytes: Vec<u8>,
    /// The block's events as the plugin is to hear them.
    events: Vec<Timed<BlockEvent>>,
    /// `untracked_notes` stays zero here: the table counts those.
    counts: InputCounts,
    /// Whoever pushes keeps the block's events if the plugin is not given it.
    keeps_events: bool,
}

fn count(n: NonZeroU32) -> usize {
    usize::try_from(n.get()).unwrap_or(usize::MAX)
}

fn lost(n: usize) -> Losses {
    Losses::refused(u64::try_from(n).unwrap_or(u64::MAX))
}

impl BlockInput {
    /// The lists of an activation. `most_changed` is the most parameters the format changes in one
    /// block.
    pub(crate) fn new(
        setup: &Setup,
        ports: &[NotePort],
        params: Box<[ParamAccepts]>,
        most_changed: usize,
    ) -> BlockInput {
        let events = count(setup.capacity.events);
        let param_changes = count(setup.capacity.param_changes);
        let notes = count(setup.capacity.notes);
        BlockInput {
            max_block: setup.max_block.get(),
            params: BlockParams::new(param_changes, params.len()),
            notes_as_midi_ports: ports.iter().map(|port| port.notes_as_midi).collect(),
            maps: ports.iter().map(|port| port.map.clone()).collect(),
            accepts: Accepts {
                event_inputs: ports.iter().map(|port| port.accepts).collect(),
                params: params.into_vec(),
                most_params_changed: most_changed,
            },
            pushed: Vec::with_capacity(events.saturating_add(notes)),
            most_events: events,
            reserved: notes,
            last_event: None,
            table: NoteTable::new(notes, events.saturating_add(notes)).with_ports(ports.len()),
            pedals: Pedals::new(ports.len()),
            bytes: Vec::with_capacity(MAX_SYSEX_BYTES),
            events: Vec::with_capacity(events.saturating_add(notes).saturating_add(notes)),
            counts: InputCounts::default(),
            keeps_events: false,
        }
    }

    /// What a push is checked against.
    pub(crate) fn accepts(&self) -> &Accepts {
        &self.accepts
    }

    pub(crate) fn push_event<'a>(
        &mut self,
        event: Timed<Event<'a>>,
    ) -> Result<(), PushError<Timed<Event<'a>>>> {
        match self.check_event(&event) {
            Ok(taken) => {
                if let Event::SysEx { data, .. } = event.value {
                    self.bytes.extend_from_slice(data);
                }
                match taken {
                    Input::Event(taken) => self.pushed.push(Timed::new(event.offset, taken)),
                    Input::Change { slot, value } => {
                        self.params
                            .add_change(event.offset, slot, value, Source::Controller);
                        self.params.controllers += 1;
                    }
                }
                self.last_event = Some(event.offset);
                self.pedals.push(&event.value);
                Ok(())
            }
            Err(kind) => {
                self.counts.events_lost += lost(1);
                Err(PushError::new(kind, event))
            }
        }
    }

    /// What `event` is to the block, when the next one can take it. A system exclusive message's
    /// bytes are appended once it is taken.
    fn check_event(&self, event: &Timed<Event<'_>>) -> Result<Input, PushErrorKind> {
        self.accepts.check_event(&event.value)?;
        // A Note Off has places of its own beside the events, so a note that was given can always
        // be ended.
        let reserved = match event.value {
            Event::NoteOff { .. } => self.reserved,
            _ => 0,
        };
        let mut room = self.pushed.len() < self.most_events.saturating_add(reserved);
        let note = |on, port, channel, key, velocity, id| {
            BlockEvent::Note(Note {
                on,
                port,
                channel,
                key,
                velocity,
                id,
            })
        };
        let taken = match event.value {
            Event::NoteOn {
                port,
                channel,
                key,
                velocity,
                id,
            } => note(true, port, channel, key, velocity, id),
            Event::NoteOff {
                port,
                channel,
                key,
                velocity,
                id,
            } => note(false, port, channel, key, velocity, id),
            Event::NoteChoke {
                port,
                channel,
                key,
                id,
            } => BlockEvent::Choke {
                port,
                channel,
                key,
                id,
            },
            Event::NoteExpression {
                port,
                channel,
                key,
                id,
                expression,
            } => BlockEvent::Expression {
                port,
                channel,
                key,
                id,
                expression,
            },
            Event::Midi {
                port,
                channel,
                message,
            } => {
                if let Some(map) = self.maps.get(usize::from(port)).and_then(Option::as_ref)
                    && !matches!(message, Message::PolyphonicKeyPressure { .. })
                {
                    // The plugin assigned the controller, so the parameter's flags do not refuse it.
                    let (slot, value) = controller_value(message)
                        .and_then(|(controller, value)| {
                            Some((map.slot(usize::from(channel), controller)?, value))
                        })
                        .ok_or(PushErrorKind::UnsupportedEvent)?;
                    check_place(
                        event.offset,
                        self.last_event,
                        self.max_block,
                        self.params
                            .change_room(slot, self.accepts.most_params_changed),
                    )?;
                    return Ok(Input::Change { slot, value });
                }
                BlockEvent::Midi {
                    port,
                    channel,
                    message,
                }
            }
            Event::SysEx { port, data } => {
                room &= data.len() <= MAX_SYSEX_BYTES - self.bytes.len();
                BlockEvent::SysEx {
                    port,
                    start: self.bytes.len(),
                    len: data.len(),
                }
            }
            _ => return Err(PushErrorKind::UnsupportedEvent),
        };
        check_place(event.offset, self.last_event, self.max_block, room)?;
        Ok(Input::Event(taken))
    }

    pub(crate) fn push_param(
        &mut self,
        change: Timed<ParamChange>,
    ) -> Result<(), PushError<Timed<ParamChange>>> {
        match self.check_change(&change) {
            Ok(slot) => {
                self.params
                    .add_change(change.offset, slot, change.value.value, Source::Change);
                self.params.last_change = Some(change.offset);
                Ok(())
            }
            Err(kind) => {
                self.counts.params_lost += lost(1);
                Err(PushError::new(kind, change))
            }
        }
    }

    /// The slot of the parameter `change` is of, when the next block can take it.
    fn check_change(&self, change: &Timed<ParamChange>) -> Result<usize, PushErrorKind> {
        let slot = self.accepts.check_change(change.value.id)?;
        check_place(
            change.offset,
            self.params.last_change,
            self.max_block,
            self.params
                .change_room(slot, self.accepts.most_params_changed),
        )?;
        Ok(slot)
    }

    pub(crate) fn push_modulation(
        &mut self,
        modulation: Timed<ParamModulation>,
    ) -> Result<(), PushError<Timed<ParamModulation>>> {
        match self.check_modulation(&modulation) {
            Ok(slot) => {
                let amount = modulation.value.amount;
                self.params
                    .modulations
                    .push(Timed::new(modulation.offset, (slot, amount)));
                self.params.last_modulation = Some(modulation.offset);
                Ok(())
            }
            Err(kind) => {
                self.counts.params_lost += lost(1);
                Err(PushError::new(kind, modulation))
            }
        }
    }

    /// The slot of the parameter `modulation` is of, when the next block can take it.
    fn check_modulation(
        &self,
        modulation: &Timed<ParamModulation>,
    ) -> Result<usize, PushErrorKind> {
        let slot = self.accepts.check_modulation(modulation.value.id)?;
        let room = self.params.value_room() > 0;
        check_place(
            modulation.offset,
            self.params.last_modulation,
            self.max_block,
            room,
        )?;
        Ok(slot)
    }

    /// The slot of the parameter `change` is a value of, when it takes one; counted when it does
    /// not.
    pub(crate) fn settable_slot(
        &mut self,
        change: ParamChange,
    ) -> Result<usize, PushError<ParamChange>> {
        self.accepts.check_change(change.id).map_err(|kind| {
            self.counts.params_lost += lost(1);
            PushError::new(kind, change)
        })
    }

    /// Leaves out the changes pushed by name before a load that replaces them, and counts them
    /// as refused.
    pub(crate) fn drop_replaced_changes(&mut self) {
        self.counts.params_lost += lost(self.params.drop_named_changes());
    }

    /// Makes the block of `frames` frames: its events are put in order. On an error there is
    /// nothing to deliver, and [`end`](Self::end) still ends the block.
    pub(crate) fn begin(&mut self, frames: Samples) -> Result<(), &'static str> {
        // Each call takes its items in offset order, so its last is its latest.
        let past = |offset: Option<Samples>| offset.is_some_and(|offset| offset >= frames);
        if past(self.last_event)
            || past(self.params.last_change)
            || past(self.params.last_modulation)
        {
            return Err("process: a pushed event is at or past the block's frames");
        }
        self.table.resolve(&self.pushed, &mut self.events);
        self.lift_pedals();
        self.params.sort();
        Ok(())
    }

    /// Puts at the block's start what lets up the pedals that are to be lifted, as far as it has
    /// room beside what was pushed.
    fn lift_pedals(&mut self) {
        let most = self
            .most_events
            .saturating_add(self.reserved.saturating_mul(2));
        let resolved = self.events.len();
        let BlockInput {
            pedals,
            events,
            params,
            maps,
            accepts,
            ..
        } = self;
        pedals.begin(|pedal| {
            let Some(message) = pedal.up() else {
                return true;
            };
            match maps.get(usize::from(pedal.port)).and_then(Option::as_ref) {
                // A VST 3 plugin has the pedal as the parameter it mapped it to.
                Some(map) => {
                    let mapped = controller_value(message).and_then(|(controller, value)| {
                        Some((map.slot(usize::from(pedal.channel), controller)?, value))
                    });
                    let Some((slot, value)) = mapped else {
                        return true;
                    };
                    let has_room = params.change_room(slot, accepts.most_params_changed);
                    if has_room {
                        params.add_change(Samples::ZERO, slot, value, Source::Lift);
                    }
                    has_room
                }
                None => {
                    let has_room = events.len() < most;
                    if has_room {
                        let up = BlockEvent::Midi {
                            port: pedal.port,
                            channel: pedal.channel,
                            message,
                        };
                        events.push(Timed::new(Samples::ZERO, up));
                    }
                    has_room
                }
            }
        });
        let lifted = self.events.len() - resolved;
        self.events.rotate_right(lifted);
    }

    /// Counts events of the block that the format has no form of, or the plugin did not take.
    pub(crate) fn drop_events(&mut self, events: Losses) {
        self.counts.events_lost += events;
    }

    pub(crate) fn keep_events(&mut self) {
        self.keeps_events = true;
    }

    /// Ends the block: what was pushed for it is gone, delivered or not.
    pub(crate) fn end(&mut self, ran: bool, is_given: bool) {
        self.pedals.end(ran);
        if ran {
            self.table.commit();
            let as_midi = self.events.iter().filter(
                |t| matches!(t.value, BlockEvent::Note(note) if self.sends_midi(note.port)),
            );
            self.counts.notes_as_midi = self
                .counts
                .notes_as_midi
                .saturating_add(u64::try_from(as_midi.count()).unwrap_or(u64::MAX));
        } else {
            self.table.roll_back();
            let controllers = self.params.controllers;
            // Events that are pushed again are not lost.
            if is_given || !self.keeps_events {
                self.counts.events_lost += lost(self.pushed.len() + controllers);
            }
            self.counts.params_lost += lost(
                self.params.changes.len() - controllers - self.params.lifts()
                    + self.params.modulations.len(),
            );
        }
        self.clear();
    }

    /// Forgets what was pushed for the next block. The notes that sound stay as they are.
    pub(crate) fn clear(&mut self) {
        self.params.clear();
        self.last_event = None;
        self.pushed.clear();
        self.bytes.clear();
        self.events.clear();
        self.pedals.clear();
        self.keeps_events = false;
    }

    /// The plugin's notes are over: the next block stops every note that was sounding, and lifts
    /// every pedal that was down.
    pub(crate) fn reset(&mut self) {
        self.table.reset();
        self.pedals.lift();
    }

    /// The block's events, in the order the plugin is to hear them.
    pub(crate) fn events(&self) -> &[Timed<BlockEvent>] {
        &self.events
    }

    /// The bytes of a [`BlockEvent::SysEx`] of this block.
    pub(crate) fn sysex(&self, start: usize, len: usize) -> &[u8] {
        &self.bytes[start..start + len]
    }

    /// Whether the port's notes go as MIDI messages. A port the plugin does not have takes none.
    pub(crate) fn sends_midi(&self, port: u16) -> bool {
        self.notes_as_midi_ports.get(usize::from(port)) == Some(&true)
    }

    pub(crate) fn note_table(&mut self) -> &mut NoteTable {
        &mut self.table
    }

    pub(crate) fn counts(&self) -> InputCounts {
        InputCounts {
            untracked_notes: self.table.untracked(),
            ..self.counts
        }
    }
}

/// Empties a list of events and gives it back for events of another lifetime, keeping its room: the
/// standard library collects a `Vec`'s own iterator back into the allocation it came from when the
/// two element types have one layout. The lists of a block borrow that block's system exclusive
/// bytes, and this is how one list serves every block.
pub(crate) fn emptied<T, U>(mut list: Vec<T>) -> Vec<U> {
    list.clear();
    list.into_iter().filter_map(|_| None).collect()
}

#[cfg(test)]
mod tests {
    use tutti_buffers::MaxBlock;
    use tutti_midi1::U7;
    use tutti_midi1::channel_voice::NoteNumber;
    use tutti_midi1::control_change::ControllerNumber;
    use tutti_plugin_types::{Expression, Layout, MidiAccepts, ParamFlags, ParamId, Ports};
    use tutti_units::{SampleRate, Velocity};

    use super::*;

    fn change(id: u32) -> Timed<ParamChange> {
        Timed::new(
            Samples::ZERO,
            ParamChange {
                id: ParamId::new(id),
                value: Normalized::clamped(0.5),
            },
        )
    }

    fn setup() -> Setup {
        Setup::new(
            SampleRate::HZ_48000,
            MaxBlock::new(Samples::new(64)).unwrap(),
            Layout::default_for(&Ports::default()),
        )
    }

    /// A port that takes nothing of a kind refuses it: a note, a note expression, a channel message
    /// and a SysEx message.
    #[test]
    fn a_port_refuses_what_it_does_not_take() {
        let port = NotePort {
            accepts: PortAccepts {
                channels: 16,
                ..PortAccepts::default()
            },
            notes_as_midi: false,
            map: None,
        };
        let mut input = BlockInput::new(&setup(), &[port], Box::default(), 0);
        let key = NoteNumber::new(60).unwrap();
        let events = [
            Event::NoteOn {
                port: 0,
                channel: 0,
                key,
                velocity: Velocity::clamped(0.5),
                id: None,
            },
            Event::NoteOff {
                port: 0,
                channel: 0,
                key,
                velocity: Velocity::clamped(0.5),
                id: None,
            },
            Event::NoteChoke {
                port: 0,
                channel: 0,
                key,
                id: None,
            },
            Event::NoteExpression {
                port: 0,
                channel: 0,
                key,
                id: None,
                expression: Expression::Brightness(Normalized::clamped(0.5)),
            },
            Event::Midi {
                port: 0,
                channel: 0,
                message: Message::PolyphonicKeyPressure {
                    note: key,
                    pressure: U7::MAX,
                },
            },
            Event::SysEx {
                port: 0,
                data: &[0xf0, 0xf7],
            },
        ];
        for event in events {
            let refused = input
                .push_event(Timed::new(Samples::ZERO, event))
                .unwrap_err();
            assert_eq!(refused.kind(), PushErrorKind::UnsupportedEvent, "{event:?}");
        }
    }

    /// A block's list of events is one allocation however often it is emptied for another lifetime:
    /// the audio thread relies on it.
    #[test]
    fn an_emptied_list_keeps_its_allocation() {
        let mut list: Vec<&[u8]> = Vec::with_capacity(100);
        let bytes = vec![1, 2, 3];
        list.push(&bytes);
        let at = list.as_ptr().addr();
        let list: Vec<&'static [u8]> = emptied(list);
        assert_eq!((list.len(), list.capacity()), (0, 100));
        assert_eq!(list.as_ptr().addr(), at);
    }

    /// A mapped controller's parameter counts among those that change in a block, as a named
    /// change's does.
    #[test]
    fn a_controller_of_one_parameter_too_many_is_refused() {
        let map = ControllerMap::new(1);
        for (controller, slot) in [(1, 0), (2, 1), (3, 2)] {
            map.assign(0, controller, slot);
        }
        let port = NotePort {
            accepts: PortAccepts {
                channels: 1,
                notes: true,
                midi: MidiAccepts::Mapped,
                ..PortAccepts::default()
            },
            notes_as_midi: false,
            map: Some(map),
        };
        let params = (0..3)
            .map(|id| ParamAccepts::new(ParamId::new(id), ParamFlags::empty()))
            .collect();
        let mut input = BlockInput::new(&setup(), &[port], params, 2);
        let control = |controller| {
            Timed::new(
                Samples::ZERO,
                Event::Midi {
                    port: 0,
                    channel: 0,
                    message: Message::ControlChange {
                        controller: ControllerNumber::new(controller).unwrap(),
                        value: U7::MAX,
                    },
                },
            )
        };
        input.push_event(control(1)).unwrap();
        input.push_param(change(1)).unwrap();
        input.push_event(control(2)).unwrap();
        let refused = input.push_event(control(3)).unwrap_err();
        assert_eq!(refused.kind(), PushErrorKind::Full);
        input.end(true, true);
        input.push_event(control(3)).unwrap();
    }

    /// VST 3 changes at most as many parameters a block as it has queues; a further change of one
    /// of them still fits.
    #[test]
    fn a_change_of_one_parameter_too_many_is_refused() {
        let setup = setup();
        let params = (0..3)
            .map(|id| ParamAccepts::new(ParamId::new(id), ParamFlags::empty()))
            .collect();
        let mut input = BlockInput::new(&setup, &[], params, 2);
        input.push_param(change(0)).unwrap();
        input.push_param(change(1)).unwrap();
        input.push_param(change(0)).unwrap();
        let refused = input.push_param(change(2)).unwrap_err();
        assert_eq!(refused.kind(), PushErrorKind::Full);
        assert_eq!(refused.into_inner(), change(2));
        input.end(true, true);
        input.push_param(change(2)).unwrap();
    }
}
