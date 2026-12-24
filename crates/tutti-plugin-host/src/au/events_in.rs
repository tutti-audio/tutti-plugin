//! The events of a block as the packets an Audio Unit is given.

use tutti_au::tutti_events::Timed;
use tutti_au::tutti_ump::{Address, Group, Message, Ump};
use tutti_au::{Event, MidiEvent};
use tutti_midi1::MidiChannel;
use tutti_plugin_types::OutEvent;
use tutti_plugin_ump::{ToUmpError, to_ump};

use crate::input::BlockInput;
use crate::note_table::BlockEvent;

/// Adds the packets of `event`, and says whether it had any and they all fit.
pub(crate) fn push(
    list: &mut Vec<Timed<Event>>,
    event: &Timed<BlockEvent>,
    input: &BlockInput,
) -> bool {
    let Some((port, sent)) = out_event(&event.value, input) else {
        return false;
    };
    let Ok(cable) = u8::try_from(port) else {
        return false;
    };
    let mut push = |packet: Ump| {
        let fits = list.len() < list.capacity();
        if fits {
            list.push(Timed::new(event.offset, MidiEvent { cable, packet }.into()));
        }
        fits
    };
    // The cable says which port: every packet is of the first group.
    match to_ump(&sent, Group::MIN) {
        Ok(mut packets) => packets.all(&mut push),
        // A Control Change that has no MIDI 2.0 message of its own, such as a bank select: it goes as MIDI 1.0.
        Err(ToUmpError::Controller(_)) => midi1(&sent).is_some_and(push),
        Err(_) => false,
    }
}

fn midi1(event: &OutEvent<'_>) -> Option<Ump> {
    let OutEvent::Midi {
        channel, message, ..
    } = *event
    else {
        return None;
    };
    let address = Address {
        group: Group::MIN,
        channel: MidiChannel::new(u8::try_from(channel).ok()?)?,
    };
    Some(Ump::from(Message::midi1(address, message)))
}

/// `event` as the conversion takes it, with its port. A choke is none: the ports take none.
fn out_event<'a>(event: &BlockEvent, input: &'a BlockInput) -> Option<(u16, OutEvent<'a>)> {
    Some(match *event {
        BlockEvent::Note(note) => {
            let (port, channel, key, velocity) = (note.port, note.channel, note.key, note.velocity);
            let id = note.id.map(Into::into);
            let event = if note.on {
                OutEvent::NoteOn {
                    port,
                    channel,
                    key,
                    velocity,
                    id,
                }
            } else {
                OutEvent::NoteOff {
                    port,
                    channel,
                    key,
                    velocity,
                    id,
                }
            };
            (port, event)
        }
        BlockEvent::Choke { .. } => return None,
        BlockEvent::Expression {
            port,
            channel,
            key,
            id,
            expression,
        } => (
            port,
            OutEvent::NoteExpression {
                port,
                channel: Some(channel),
                key: Some(key),
                id: id.map(Into::into),
                expression,
            },
        ),
        BlockEvent::Midi {
            port,
            channel,
            message,
        } => (
            port,
            OutEvent::Midi {
                port,
                channel,
                message,
            },
        ),
        BlockEvent::SysEx { port, start, len } => (
            port,
            OutEvent::SysEx {
                port,
                data: input.sysex(start, len),
            },
        ),
    })
}
