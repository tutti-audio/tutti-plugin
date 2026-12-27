//! The events of a block as the packets an Audio Unit is given.

use tutti_au::tutti_events::Timed;
use tutti_au::tutti_ump::translation::{Pushed, Translator};
use tutti_au::tutti_ump::{Address, Group, Message, Ump};
use tutti_au::{Event, MidiEvent};
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{MidiChannel, channel_voice};
use tutti_plugin_types::OutEvent;
use tutti_plugin_ump::to_ump;
use tutti_units::Losses;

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

    /// What the translators took and then discarded: a Data Entry still waiting for its other
    /// half when a Reset All Controllers came. The count only grows.
    pub(crate) fn losses(&self) -> Losses {
        self.translators
            .iter()
            .fold(Losses::ZERO, |lost, translator| lost + translator.losses())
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
                Pushed::Packet(packet) => push(port, packet),
                Pushed::Kept => true,
                Pushed::Discarded => false,
            };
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
) -> Pushed {
    // It is for the next note, which has its whole velocity in its own event.
    if let channel_voice::Message::ControlChange {
        controller: ControllerNumber::HIGH_RESOLUTION_VELOCITY_PREFIX,
        ..
    } = message
    {
        return Pushed::Discarded;
    }
    let address = Address {
        group: Group::MIN,
        channel,
    };
    translator.push(Message::midi1(address, message).into())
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
    use tutti_buffers::MaxBlock;
    use tutti_midi1::U7;
    use tutti_plugin_types::{Layout, Ports};
    use tutti_units::{SampleRate, Samples};

    use super::*;
    use crate::Setup;

    fn control(translator: &mut Translator, controller: u8, value: u8) -> Pushed {
        let message = channel_voice::Message::ControlChange {
            controller: ControllerNumber::new(controller).expect("a controller"),
            value: U7::new(value).expect("seven bits"),
        };
        translate(translator, MidiChannel::MIN, message)
    }

    #[test]
    fn a_data_entry_needs_a_selected_parameter() {
        let mut translator = Sender::new(1).translators[0].clone();
        assert_eq!(control(&mut translator, 6, 12), Pushed::Discarded);
        // RPN 0, the pitch bend range.
        assert_eq!(control(&mut translator, 101, 0), Pushed::Kept);
        assert_eq!(control(&mut translator, 100, 0), Pushed::Kept);
        for (controller, value, word) in [(6, 12, 12 << 25), (38, 1, 12 << 25 | 1 << 18)] {
            let Pushed::Packet(packet) = control(&mut translator, controller, value) else {
                panic!("controller {controller} has no packet");
            };
            assert_eq!(packet.words(), [0x4020_0000, word]);
        }
    }

    /// A CC 38 ahead of its CC 6 waits for it, and a Reset All Controllers discards it.
    #[test]
    fn a_data_entry_a_reset_discards_is_counted() {
        let mut sender = Sender::new(1);
        for (controller, value) in [(101, 0), (100, 0), (38, 1)] {
            let _ = control(&mut sender.translators[0], controller, value);
        }
        assert_eq!(sender.losses(), Losses::ZERO);
        let _ = control(&mut sender.translators[0], 121, 0);
        assert_eq!(sender.losses(), Losses::lost(1));
    }

    #[test]
    fn a_velocity_prefix_has_no_message() {
        let mut translator = Translator::new();
        assert_eq!(control(&mut translator, 88, 1), Pushed::Discarded);
    }

    /// CC 6 and CC 38 set the selected parameter; with none selected they do nothing
    /// (M2-104 Appendix D.3.3), and the unit gets nothing of them.
    #[test]
    fn a_data_entry_with_no_parameter_selected_is_not_taken() {
        let setup = Setup::new(
            SampleRate::HZ_48000,
            MaxBlock::new(Samples::new(64)).unwrap(),
            Layout::default_for(&Ports::default()),
        );
        let input = BlockInput::new(&setup, &[], Box::default(), 0);
        let mut sender = Sender::new(1);
        let mut list = Vec::with_capacity(8);
        for controller in [6, 38] {
            let event = BlockEvent::Midi {
                port: 0,
                channel: 0,
                message: channel_voice::Message::ControlChange {
                    controller: ControllerNumber::new(controller).expect("a controller"),
                    value: U7::new(1).expect("seven bits"),
                },
            };
            let event = Timed::new(Samples::ZERO, event);
            assert!(!sender.push(&mut list, &event, &input), "CC {controller}");
        }
        assert!(list.is_empty());
    }
}
