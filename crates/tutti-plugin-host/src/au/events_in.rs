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
    /// One per port: a program change carries the bank selected before it, and an RPN or NRPN is several messages.
    translators: Box<[Translator]>,
}

impl Sender {
    pub(crate) fn new(ports: usize) -> Sender {
        Sender {
            translators: (0..ports).map(|_| Translator::new()).collect(),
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
            // `None` is a part of a message that a later one completes.
            return translate(translator, channel, message).is_none_or(|packet| push(port, packet));
        }
        let Some((port, sent)) = out_event(&event.value, input) else {
            return false;
        };
        // The cable says which port: every packet is of the first group.
        to_ump(&sent, Group::MIN).is_ok_and(|mut packets| packets.all(|packet| push(port, packet)))
    }
}

/// `message` in MIDI 2.0, with what came before it on its channel.
fn translate(
    translator: &mut Translator,
    channel: MidiChannel,
    message: channel_voice::Message,
) -> Option<Ump> {
    let address = Address {
        group: Group::MIN,
        channel,
    };
    let packet = translator.push(Message::midi1(address, message).into());
    let is_data_entry = matches!(
        message,
        channel_voice::Message::ControlChange { controller, .. }
            if controller == ControllerNumber::DATA_ENTRY_MSB
    );
    // Many senders give no lower half, so the upper one takes effect at once, as in MIDI 1.0.
    let data = is_data_entry.then(|| translator.flush_channel(address));
    data.flatten().or(packet)
}

/// `event` as the conversion takes it, with its port. A choke is none, as the ports take none, and a MIDI 1.0 message
/// has a way of its own.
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
