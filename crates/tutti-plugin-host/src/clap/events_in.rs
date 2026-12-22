//! CLAP's one input list: the parameter values, the pushed changes and the notes, merged by offset with the parameters
//! first at one offset.

use tutti_clap::tutti_events::Timed;
use tutti_clap::{
    Event, EventBody, Note as ClapNote, NoteAddress, NoteId, NoteOn, NoteOnAddress, OutEvents,
    ParamValue, PortIndex,
};
use tutti_midi1::MidiChannel;
use tutti_param::ParamId;
use tutti_units::Samples;

use crate::note_table::{Note, NoteTable};

/// The events of one block, built in a list sized at activation.
pub(crate) struct EventList {
    events: Box<[Timed<Event<'static>>]>,
    len: usize,
}

impl EventList {
    pub(crate) fn with_capacity(capacity: usize) -> EventList {
        let empty = Timed {
            offset: Samples::ZERO,
            value: value(ParamValue::new(ParamId::new(0), 0.0)),
        };
        EventList {
            events: vec![empty; capacity].into_boxed_slice(),
            len: 0,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.len = 0;
    }

    /// Appends one event. The list is sized for every value, change and note a block can have.
    pub(crate) fn push(&mut self, offset: Samples, event: Event<'static>) {
        if let Some(slot) = self.events.get_mut(self.len) {
            *slot = Timed {
                offset,
                value: event,
            };
            self.len += 1;
        }
    }

    pub(crate) fn as_slice(&self) -> &[Timed<Event<'static>>] {
        &self.events[..self.len]
    }
}

pub(crate) fn value(value: ParamValue) -> Event<'static> {
    Event::new(EventBody::ParamValue(value))
}

/// A note as CLAP says it; `None` for a port or channel CLAP cannot name, which the push refuses.
pub(crate) fn note(note: &Note) -> Option<Event<'static>> {
    let port = PortIndex::new(i16::try_from(note.port).ok()?)?;
    let channel = MidiChannel::new(u8::try_from(note.channel).ok()?)?;
    let mut address = NoteOnAddress::new(port, channel, note.key);
    if let Some(id) = note.id.and_then(|id| NoteId::new(id.get())) {
        address = address.with_note_id(id);
    }
    Some(Event::new(if note.on {
        EventBody::NoteOn(NoteOn::new(address, note.velocity))
    } else {
        EventBody::NoteOff(ClapNote::new(NoteAddress::from(address), note.velocity))
    }))
}

/// Takes the notes the plugin ended out of the table, and answers how many note ends it wrote: the layer has used them,
/// so they are not lost.
pub(crate) fn end_notes(out: &OutEvents, table: &mut NoteTable) -> usize {
    let mut ends = 0;
    for event in out {
        if let EventBody::NoteEnd(address) = event.value.body {
            table.end(
                address
                    .port_index
                    .and_then(|port| u16::try_from(port.get()).ok()),
                address.channel.map(|channel| u16::from(channel.get())),
                address.key,
                address
                    .note_id
                    .and_then(|id| tutti_plugin_types::NoteId::new(id.get())),
            );
            ends += 1;
        }
    }
    ends
}
