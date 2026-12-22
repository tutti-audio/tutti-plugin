//! What the app gives a block beside its audio: the notes and parameter changes pushed to a processor, checked at the
//! push and kept until the next block takes them.
//!
//! Every list here is sized at activation from [`Capacity`](tutti_plugin_types::Capacity) and never grows: a push past
//! it is refused. Nothing here allocates, frees, locks or waits.

use std::fmt;
use std::num::NonZeroU32;

use tutti_events::Timed;
use tutti_midi1::channel_voice::Message;
use tutti_plugin_types::{Event, ParamChange, ParamFlags, ParamId, Setup};
use tutti_units::{Losses, Normalized, Samples};

use crate::note_table::{Note, NoteTable};

/// Why a push was refused. The item is in the [`PushError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PushErrorKind {
    /// The block's list is at its capacity: the events at [`Capacity::events`](tutti_plugin_types::Capacity::events),
    /// the parameter changes at [`Capacity::points`](tutti_plugin_types::Capacity::points), and for VST 3 the
    /// parameters that change in one block at 128.
    Full,
    /// The offset is before that of the last one pushed to the same list.
    Unsorted,
    /// The offset is at or past the activation's largest block.
    PastBlock,
    /// The plugin has no event input port of this index.
    NoSuchPort,
    /// The port declares no channel of this number.
    NoSuchChannel,
    /// The plugin has no parameter of this id.
    NoSuchParam,
    /// The parameter is read-only.
    ReadOnly,
    /// The parameter is declared with a range that is none (CLAP).
    NoRange,
    /// A MIDI note on or note off: a note is an [`Event::NoteOn`] or an [`Event::NoteOff`], which the layer tracks.
    NoteAsMidi,
    /// The layer does not deliver this event: a note expression, a MIDI or SysEx message, or a note for a CLAP port
    /// that does not take CLAP note events.
    NotDelivered,
}

impl PushErrorKind {
    fn reason(self) -> &'static str {
        match self {
            PushErrorKind::Full => "push: the block's list is full",
            PushErrorKind::Unsorted => "push: the offset is before the last one pushed",
            PushErrorKind::PastBlock => "push: the offset is past the largest block",
            PushErrorKind::NoSuchPort => "push: the plugin has no such event input port",
            PushErrorKind::NoSuchChannel => "push: the port has no such channel",
            PushErrorKind::NoSuchParam => "push: the plugin has no such parameter",
            PushErrorKind::ReadOnly => "push: the parameter is read-only",
            PushErrorKind::NoRange => "push: the parameter is declared with a range that is none",
            PushErrorKind::NoteAsMidi => "push: a note is pushed as a note, not as a MIDI message",
            PushErrorKind::NotDelivered => "push: this event is not delivered to this port",
        }
    }
}

/// A push that was refused, and the item it was given.
pub struct PushError<T> {
    kind: PushErrorKind,
    item: T,
}

impl<T> PushError<T> {
    /// Why the push was refused.
    #[must_use]
    pub fn kind(&self) -> PushErrorKind {
        self.kind
    }

    /// The item, given back.
    pub fn into_inner(self) -> T {
        self.item
    }
}

impl<T: fmt::Debug> fmt::Debug for PushError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushError")
            .field("kind", &self.kind)
            .field("item", &self.item)
            .finish()
    }
}

impl<T> fmt::Display for PushError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.kind.reason())
    }
}

impl<T: fmt::Debug> std::error::Error for PushError<T> {}

/// What one event input port takes, as read at activation.
#[derive(Debug, Clone, Copy)]
pub(crate) struct NotePort {
    pub(crate) channels: usize,
    /// The port takes the format's note events.
    pub(crate) notes: bool,
}

/// What a push needs to know of one parameter. The activation gives them in id order, which is slot order.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ParamSlot {
    pub(crate) id: ParamId,
    /// Why a change of it is refused, when it is.
    pub(crate) refused: Option<PushErrorKind>,
}

impl ParamSlot {
    /// A parameter with `flags`.
    pub(crate) fn new(id: ParamId, flags: ParamFlags) -> ParamSlot {
        ParamSlot {
            id,
            refused: flags
                .contains(ParamFlags::READ_ONLY)
                .then_some(PushErrorKind::ReadOnly),
        }
    }
}

/// One parameter change of a block.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Point {
    pub(crate) slot: usize,
    pub(crate) value: Normalized,
}

/// The notes and parameter changes of one block, and the active-note table they pass through.
pub(crate) struct BlockInput {
    max_block: usize,
    ports: Box<[NotePort]>,
    params: Box<[ParamSlot]>,
    /// The pushed notes, in offset order. Never longer than `most_events`.
    pushed: Vec<Timed<Note>>,
    most_events: usize,
    /// The pushed parameter changes, in offset order. Never longer than `most_points`.
    points: Vec<Timed<Point>>,
    most_points: usize,
    /// Which slots `points` changes, how many they are, and the most the format changes in one block.
    changed: Box<[bool]>,
    changed_len: usize,
    most_changed: usize,
    table: NoteTable,
    /// The block's notes as the plugin is to hear them.
    notes: Vec<Timed<Note>>,
    events_dropped: Losses,
    params_dropped: Losses,
}

fn count(n: NonZeroU32) -> usize {
    usize::try_from(n.get()).unwrap_or(usize::MAX)
}

fn lost(n: usize) -> Losses {
    Losses::refused(u64::try_from(n).unwrap_or(u64::MAX))
}

impl BlockInput {
    /// The lists of an activation. `most_changed` is the most parameters the format changes in one block.
    pub(crate) fn new(
        setup: &Setup,
        ports: Box<[NotePort]>,
        params: Box<[ParamSlot]>,
        most_changed: usize,
    ) -> BlockInput {
        let events = count(setup.capacity.events);
        let points = count(setup.capacity.points);
        let notes = count(setup.capacity.notes);
        BlockInput {
            max_block: setup.max_block.get(),
            ports,
            changed: vec![false; params.len()].into_boxed_slice(),
            params,
            pushed: Vec::with_capacity(events),
            most_events: events,
            points: Vec::with_capacity(points),
            most_points: points,
            changed_len: 0,
            most_changed,
            table: NoteTable::new(notes),
            notes: Vec::with_capacity(events.saturating_add(notes)),
            events_dropped: Losses::default(),
            params_dropped: Losses::default(),
        }
    }

    pub(crate) fn push_event<'a>(
        &mut self,
        event: Timed<Event<'a>>,
    ) -> Result<(), PushError<Timed<Event<'a>>>> {
        match self.check_event(&event) {
            Ok(note) => {
                self.pushed.push(Timed::new(event.offset, note));
                Ok(())
            }
            Err(kind) => {
                self.events_dropped += lost(1);
                Err(PushError { kind, item: event })
            }
        }
    }

    /// The note `event` is, when the next block can take it.
    fn check_event(&self, event: &Timed<Event<'_>>) -> Result<Note, PushErrorKind> {
        let (on, port, channel, key, velocity, id) = match event.value {
            Event::NoteOn {
                port,
                channel,
                key,
                velocity,
                id,
            } => (true, port, channel, key, velocity, id),
            Event::NoteOff {
                port,
                channel,
                key,
                velocity,
                id,
            } => (false, port, channel, key, velocity, id),
            Event::Midi {
                message: Message::NoteOn { .. } | Message::NoteOff { .. },
                ..
            } => return Err(PushErrorKind::NoteAsMidi),
            _ => return Err(PushErrorKind::NotDelivered),
        };
        let takes = self
            .ports
            .get(usize::from(port))
            .ok_or(PushErrorKind::NoSuchPort)?;
        if usize::from(channel) >= takes.channels {
            return Err(PushErrorKind::NoSuchChannel);
        }
        if !takes.notes {
            return Err(PushErrorKind::NotDelivered);
        }
        self.check_place(
            event.offset,
            self.pushed.last().map(|t| t.offset),
            self.pushed.len() < self.most_events,
        )?;
        Ok(Note {
            on,
            port,
            channel,
            key,
            velocity,
            id,
            matched: false,
        })
    }

    /// Whether an item at `offset` can follow one at `last` in a list that has room or not.
    fn check_place(
        &self,
        offset: Samples,
        last: Option<Samples>,
        room: bool,
    ) -> Result<(), PushErrorKind> {
        if offset.get() >= self.max_block {
            Err(PushErrorKind::PastBlock)
        } else if last.is_some_and(|last| offset < last) {
            Err(PushErrorKind::Unsorted)
        } else if !room {
            Err(PushErrorKind::Full)
        } else {
            Ok(())
        }
    }

    pub(crate) fn push_param(
        &mut self,
        change: Timed<ParamChange>,
    ) -> Result<(), PushError<Timed<ParamChange>>> {
        match self.check_change(&change) {
            Ok(point) => {
                if !self.changed[point.slot] {
                    self.changed[point.slot] = true;
                    self.changed_len += 1;
                }
                self.points.push(Timed::new(change.offset, point));
                Ok(())
            }
            Err(kind) => {
                self.params_dropped += lost(1);
                Err(PushError { kind, item: change })
            }
        }
    }

    /// The point `change` is, when the next block can take it.
    fn check_change(&self, change: &Timed<ParamChange>) -> Result<Point, PushErrorKind> {
        let slot = self
            .params
            .binary_search_by_key(&change.value.id, |p| p.id)
            .map_err(|_| PushErrorKind::NoSuchParam)?;
        if let Some(kind) = self.params[slot].refused {
            return Err(kind);
        }
        self.check_place(
            change.offset,
            self.points.last().map(|t| t.offset),
            self.points.len() < self.most_points
                && (self.changed[slot] || self.changed_len < self.most_changed),
        )?;
        Ok(Point {
            slot,
            value: change.value.value,
        })
    }

    /// Makes the block of `frames` frames: its notes are resolved. On an error there is nothing to deliver, and
    /// [`end`](Self::end) still ends the block.
    pub(crate) fn begin(&mut self, frames: Samples) -> Result<(), &'static str> {
        // Both lists are in offset order, so the last of each is the latest.
        let past = |offset: Option<Samples>| offset.is_some_and(|offset| offset >= frames);
        if past(self.pushed.last().map(|t| t.offset)) || past(self.points.last().map(|t| t.offset))
        {
            return Err("process: a pushed event is at or past the block's frames");
        }
        self.table.resolve(&mut self.pushed, &mut self.notes);
        Ok(())
    }

    /// Ends the block: what was pushed for it is gone, delivered or not.
    pub(crate) fn end(&mut self, ran: bool) {
        if ran {
            self.table.commit();
        } else {
            self.table.roll_back();
            self.events_dropped += lost(self.pushed.len());
            self.params_dropped += lost(self.points.len());
        }
        for point in &self.points {
            self.changed[point.value.slot] = false;
        }
        self.changed_len = 0;
        self.pushed.clear();
        self.points.clear();
        self.notes.clear();
    }

    /// The plugin's audio state was cleared: the next block stops every note that was sounding.
    pub(crate) fn reset(&mut self) {
        self.table.reset();
    }

    /// The block's notes, in the order the plugin is to hear them.
    pub(crate) fn notes(&self) -> &[Timed<Note>] {
        &self.notes
    }

    /// The block's parameter changes, in offset order.
    pub(crate) fn points(&self) -> &[Timed<Point>] {
        &self.points
    }

    /// How many parameter values the block has room for beside the pushed changes.
    pub(crate) fn value_room(&self) -> usize {
        self.most_points - self.points.len()
    }

    /// Whether a pushed change is of the parameter in `slot`.
    #[cfg(feature = "vst3")]
    pub(crate) fn changes(&self, slot: usize) -> bool {
        self.changed[slot]
    }

    /// How many parameters the pushed changes are of.
    #[cfg(feature = "vst3")]
    pub(crate) fn changed_len(&self) -> usize {
        self.changed_len
    }

    #[cfg(feature = "clap")]
    pub(crate) fn note_table(&mut self) -> &mut NoteTable {
        &mut self.table
    }

    /// The events and the parameter changes that did not reach the plugin, and the note-ons it was given with the note
    /// table full.
    pub(crate) fn counts(&self) -> (Losses, Losses, u64) {
        (
            self.events_dropped,
            self.params_dropped,
            self.table.untracked(),
        )
    }
}

#[cfg(test)]
mod tests {
    use tutti_buffers::MaxBlock;
    use tutti_plugin_types::{Layout, Ports};
    use tutti_units::SampleRate;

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

    /// VST 3 changes at most as many parameters a block as it has queues; a further change of one of them still fits.
    #[test]
    fn a_change_of_one_parameter_more_than_the_format_carries_is_refused() {
        let setup = Setup::new(
            SampleRate::HZ_48000,
            MaxBlock::new(Samples::new(64)).unwrap(),
            Layout::default_for(&Ports::default()),
        );
        let params = (0..3)
            .map(|id| ParamSlot::new(ParamId::new(id), ParamFlags::empty()))
            .collect();
        let mut input = BlockInput::new(&setup, Box::default(), params, 2);
        input.push_param(change(0)).unwrap();
        input.push_param(change(1)).unwrap();
        input.push_param(change(0)).unwrap();
        let refused = input.push_param(change(2)).unwrap_err();
        assert_eq!(refused.kind(), PushErrorKind::Full);
        assert_eq!(refused.into_inner(), change(2));
        input.end(true);
        input.push_param(change(2)).unwrap();
    }
}
