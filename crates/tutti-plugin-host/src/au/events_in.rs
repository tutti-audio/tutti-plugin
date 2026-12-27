//! The events of a block as the packets an Audio Unit is given.

use tutti_au::tutti_events::Timed;
use tutti_au::tutti_ump::translation::Translator;
use tutti_au::tutti_ump::{Address, Group, Message, Ump};
use tutti_au::{Event, MidiEvent};
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{MidiChannel, channel_voice};
use tutti_plugin_types::OutEvent;
use tutti_plugin_ump::to_ump;

use crate::input::BlockInput;
use crate::note_table::BlockEvent;

/// Writes a block's events as packets.
pub(crate) struct Sender {
    /// One per port: a program change carries the bank selected before it, and an RPN or NRPN is
    /// several messages.
    translators: Box<[Translator]>,
}

impl Sender {
    pub(crate) fn new(ports: usize) -> Sender {
        Sender {
            // Many senders give no lower half of a Data Entry, so the upper one takes effect at once,
            // as in MIDI 1.0.
            translators: (0..ports)
                .map(|_| Translator::new().with_msb_at_once())
                .collect(),
        }
    }

    /// Adds the packets of `event`, and says whether the unit gets it: it has a message, and room.
    pub(crate) fn push(
        &mut self,
        list: &mut Vec<Timed<Event>>,
        event: &Timed<BlockEvent>,
        input: &BlockInput,
    ) -> bool {
        let mut push = |port: u16, packet: Ump| {
            let Ok(cable) = u8::try_from(port) else {
                return false;
            };
            let fits = list.len() < list.capacity();
            if fits {
                list.push(Timed::new(event.offset, MidiEvent { cable, packet }.into()));
            }
            fits
        };
        if let BlockEvent::Midi {
            port,
            channel,
            message,
        } = event.value
        {
            let translator = self.translators.get_mut(usize::from(port));
            let channel = u8::try_from(channel).ok().and_then(MidiChannel::new);
            let (Some(translator), Some(channel)) = (translator, channel) else {
                return false;
            };
            return match translate(translator, channel, message) {
                Translated::Packet(packet) => push(port, packet),
                Translated::Part => true,
                Translated::Nothing => false,
            };
        }
        let Some((port, sent)) = out_event(&event.value, input) else {
            return false;
        };
        // The cable says which port: every packet is of the first group.
        to_ump(&sent, Group::MIN).is_ok_and(|mut packets| packets.all(|packet| push(port, packet)))
    }
}

/// What a MIDI 1.0 message is in MIDI 2.0.
enum Translated {
    Packet(Ump),
    /// A part of a message that a later one completes, such as a bank select.
    Part,
    /// MIDI 2.0 has no message for it.
    Nothing,
}

/// `message` in MIDI 2.0, with what came before it on its channel.
fn translate(
    translator: &mut Translator,
    channel: MidiChannel,
    message: channel_voice::Message,
) -> Translated {
    let address = Address {
        group: Group::MIN,
        channel,
    };
    let controller = match message {
        channel_voice::Message::ControlChange { controller, .. } => Some(controller),
        _ => None,
    };
    // It is for the next note, which has its whole velocity in its own event.
    if controller == Some(ControllerNumber::HIGH_RESOLUTION_VELOCITY_PREFIX) {
        return Translated::Nothing;
    }
    let packet = translator.push(Message::midi1(address, message).into());
    packet.map_or_else(
        // A Data Entry that gives no message has no parameter selected, so there is none to change.
        || match controller {
            Some(ControllerNumber::DATA_ENTRY_MSB) => Translated::Nothing,
            _ => Translated::Part,
        },
        Translated::Packet,
    )
}

/// `event` as the conversion takes it, with its port. A choke is none, as the ports take none, and
/// a MIDI 1.0 message has a way of its own.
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
        BlockEvent::Choke { .. } | BlockEvent::Midi { .. } => return None,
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
        BlockEvent::SysEx { port, start, len } => (
            port,
            OutEvent::SysEx {
                port,
                data: input.sysex(start, len),
            },
        ),
    })
}

#[cfg(test)]
mod tests {
    use tutti_midi1::U7;

    use super::*;

    fn control(translator: &mut Translator, controller: u8, value: u8) -> Translated {
        let message = channel_voice::Message::ControlChange {
            controller: ControllerNumber::new(controller).expect("a controller"),
            value: U7::new(value).expect("seven bits"),
        };
        translate(translator, MidiChannel::MIN, message)
    }

    #[test]
    fn a_data_entry_needs_a_selected_parameter() {
        let mut translator = Sender::new(1).translators[0].clone();
        assert!(matches!(
            control(&mut translator, 6, 12),
            Translated::Nothing
        ));
        // RPN 0, the pitch bend range.
        assert!(matches!(control(&mut translator, 101, 0), Translated::Part));
        assert!(matches!(control(&mut translator, 100, 0), Translated::Part));
        for (controller, value, word) in [(6, 12, 12 << 25), (38, 1, 12 << 25 | 1 << 18)] {
            let Translated::Packet(packet) = control(&mut translator, controller, value) else {
                panic!("controller {controller} has no packet");
            };
            assert_eq!(packet.words(), [0x4020_0000, word]);
        }
    }

    #[test]
    fn a_velocity_prefix_has_no_message() {
        let mut translator = Translator::new();
        assert!(matches!(
            control(&mut translator, 88, 1),
            Translated::Nothing
        ));
    }
}
