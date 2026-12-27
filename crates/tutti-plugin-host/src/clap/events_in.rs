//! CLAP's one input list: the parameter values, the pushed changes and the block's events, merged
//! by offset with the parameters first at one offset.

use tutti_clap::tutti_events::Timed;
use tutti_clap::{
    Event, EventBody, Midi, MidiSysex, Note as ClapNote, NoteAddress, NoteExpression, NoteId,
    NoteOn, NoteOnAddress, ParamMod, ParamValue, PortIndex,
};
use tutti_midi1::channel_voice::{Message, NoteNumber};
use tutti_midi1::{MidiChannel, U7};
use tutti_ump::midi2;
use tutti_units::{RoundFrom, Samples, Velocity};

use crate::clap::expression;
use crate::input::BlockInput;
use crate::note_table::{BlockEvent, Note};

/// Appends an event to a block's list, which has room for every value, change and event a block can
/// have.
pub(crate) fn push<'a>(list: &mut Vec<Timed<Event<'a>>>, offset: Samples, event: Event<'a>) {
    if list.len() < list.capacity() {
        list.push(Timed {
            offset,
            value: event,
        });
    }
}

pub(crate) fn value(value: ParamValue) -> Event<'static> {
    Event::from(value)
}

pub(crate) fn modulation(modulation: ParamMod) -> Event<'static> {
    Event::from(modulation)
}

/// An event of the block `input` as CLAP says it; `None` for a port or channel CLAP cannot name,
/// which the push refuses.
pub(crate) fn event<'a>(event: &BlockEvent, input: &'a BlockInput) -> Option<Event<'a>> {
    let body = match *event {
        BlockEvent::Note(note) if input.sends_midi(note.port) => midi_note(&note)?,
        BlockEvent::Note(note) => clap_note(&note)?,
        BlockEvent::Choke {
            port,
            channel,
            key,
            id,
        } => {
            let mut address = NoteAddress::from(address(port, channel, key)?);
            if let Some(id) = id.and_then(|id| NoteId::new(id.get())) {
                address = address.with_note_id(id);
            }
            EventBody::NoteChoke(address)
        }
        BlockEvent::Expression {
            port,
            channel,
            key,
            id,
            expression,
        } => {
            let mut address = NoteAddress::from(address(port, channel, key)?);
            if let Some(id) = id.and_then(|id| NoteId::new(id.get())) {
                address = address.with_note_id(id);
            }
            EventBody::NoteExpression(NoteExpression::new(address, expression::clap(expression)))
        }
        BlockEvent::Midi {
            port,
            channel,
            message,
        } => midi(port, channel, message)?,
        BlockEvent::SysEx { port, start, len } => {
            EventBody::MidiSysex(MidiSysex::new(port_index(port)?, input.sysex(start, len)))
        }
    };
    Some(Event::new(body))
}

fn port_index(port: u16) -> Option<PortIndex> {
    PortIndex::new(i16::try_from(port).ok()?)
}

fn midi_channel(channel: u16) -> Option<MidiChannel> {
    MidiChannel::new(u8::try_from(channel).ok()?)
}

fn address(port: u16, channel: u16, key: NoteNumber) -> Option<NoteOnAddress> {
    Some(NoteOnAddress::new(
        port_index(port)?,
        midi_channel(channel)?,
        key,
    ))
}

fn clap_note(note: &Note) -> Option<EventBody<'static>> {
    let mut address = address(note.port, note.channel, note.key)?;
    if let Some(id) = note.id.and_then(|id| NoteId::new(id.get())) {
        address = address.with_note_id(id);
    }
    Some(if note.on {
        EventBody::NoteOn(NoteOn::new(address, note.velocity))
    } else {
        EventBody::NoteOff(ClapNote::new(NoteAddress::from(address), note.velocity))
    })
}

fn midi(port: u16, channel: u16, message: Message) -> Option<EventBody<'static>> {
    let message = tutti_midi1::Message::ChannelVoice(midi_channel(channel)?, message);
    Midi::from_message(port_index(port)?, message).map(EventBody::Midi)
}

/// A note as the MIDI message of a port that takes nothing else.
fn midi_note(note: &Note) -> Option<EventBody<'static>> {
    let message = if note.on {
        Message::NoteOn {
            note: note.key,
            velocity: note_on_velocity(note.velocity),
        }
    } else {
        Message::NoteOff {
            note: note.key,
            velocity: U7::round_from(note.velocity),
        }
    };
    midi(note.port, note.channel, message)
}

/// A note-on's velocity in MIDI, through MIDI 2.0's 16 bits and down as M2-115 has it: at least 1,
/// since a note-on of velocity 0 is a note-off.
fn note_on_velocity(velocity: Velocity) -> U7 {
    midi2::Velocity::round_from(velocity).to_note_on_u7()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A MIDI 1.0 velocity comes back as it was (M2-115 section 3.4), and silence is 1 (MIDI 1.0, Note On).
    #[test]
    fn a_note_on_never_has_velocity_0() {
        assert_eq!(note_on_velocity(Velocity::SILENT).get(), 1);
        for byte in 1..=127 {
            let byte = U7::new(byte).expect("seven bits");
            assert_eq!(note_on_velocity(Velocity::round_from(byte)), byte);
        }
    }
}
