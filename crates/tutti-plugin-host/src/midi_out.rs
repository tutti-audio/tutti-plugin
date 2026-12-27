//! The MIDI packets a unit sent, as the app's events. A packet is bytes on every system, so this
//! builds wherever its tests run.

use tutti_events::Timed;
use tutti_plugin_types::{Event, OutEvent, Output};
use tutti_plugin_ump::Converter;
use tutti_plugin_ump::tutti_ump::function_block::GroupsSpanned;
use tutti_plugin_ump::tutti_ump::{Group, MessageType, Ump};
use tutti_plugin_ump::tutti_units::{Losses, Semitones};

/// The `0xF0` and `0xF7` around a System Exclusive message.
const FRAMING: usize = 2;

pub(crate) struct Receiver {
    /// One per MIDI output: its notes, and a System Exclusive message on its way. A cable is the
    /// first Group.
    cables: Box<[Converter]>,
    /// The most bytes of the messages of one block, not counting what frames each.
    most_sysex: usize,
    /// The messages that did not fit in it.
    refused: Losses,
    /// What the unit's list and the converters had lost when the last block was read.
    lost: Losses,
}

impl Receiver {
    /// Room for `sysex_bytes` of messages in a block, from any of `cables` outputs. `bend_range`
    /// is how far a full pitch bend of one note moves it until the unit says otherwise.
    pub(crate) fn new(cables: usize, sysex_bytes: usize, bend_range: Semitones) -> Receiver {
        let cable = |_| {
            Converter::new(GroupsSpanned::MIN, bend_range)
                .with_system_exclusive(sysex_bytes.saturating_add(FRAMING))
        };
        Receiver {
            cables: (0..cables).map(cable).collect(),
            most_sysex: sysex_bytes,
            refused: Losses::ZERO,
            lost: Losses::ZERO,
        }
    }

    /// What was lost since the activation, for lack of room or in messages that broke off.
    pub(crate) fn losses(&self) -> Losses {
        self.lost + self.refused
    }

    /// Hands the app the events of a block's packets, each with its cable. `source_losses` is
    /// what the list of the packets has lost. A packet with no event, or no room, is counted.
    pub(crate) fn take(
        &mut self,
        packets: impl IntoIterator<Item = Timed<(u8, Ump)>>,
        source_losses: Losses,
        output: &mut Output,
    ) {
        let mut sysex_room = self.most_sysex;
        for timed in packets {
            let (cable, packet) = timed.value;
            let Some(converter) = self.cables.get_mut(usize::from(cable)) else {
                output.add_lost(Losses::refused(1));
                continue;
            };
            // Part of a message has no event yet; the converter counts a message it loses.
            let part =
                packet.message_type() == MessageType::SysEx7 && packet.group() == Some(Group::MIN);
            let events = converter.convert(u16::from(cable), packet);
            if events.len() == 0 && !part {
                output.add_lost(Losses::refused(1));
            }
            for event in events {
                if let Event::SysEx { data, .. } = event {
                    let Some(room) = sysex_room.checked_sub(data.len()) else {
                        self.refused += Losses::refused(1);
                        continue;
                    };
                    sysex_room = room;
                }
                if let Some(event) = out_event(event) {
                    output.push_event(Timed::new(timed.offset, event));
                }
            }
        }
        self.lost = self.cables.iter().fold(source_losses, |lost, converter| {
            lost + converter.counts().system_exclusive
        });
    }
}

/// `event` as one a plugin sent. The conversion makes no choke, the one that has no such form.
fn out_event(event: Event<'_>) -> Option<OutEvent<'_>> {
    Some(match event {
        Event::NoteOn {
            port,
            channel,
            key,
            velocity,
            id,
        } => OutEvent::NoteOn {
            port,
            channel,
            key,
            velocity,
            id: id.map(Into::into),
        },
        Event::NoteOff {
            port,
            channel,
            key,
            velocity,
            id,
        } => OutEvent::NoteOff {
            port,
            channel,
            key,
            velocity,
            id: id.map(Into::into),
        },
        Event::NoteExpression {
            port,
            channel,
            key,
            id,
            expression,
        } => OutEvent::NoteExpression {
            port,
            channel: Some(channel),
            key: Some(key),
            id: id.map(Into::into),
            expression,
        },
        Event::Midi {
            port,
            channel,
            message,
        } => OutEvent::Midi {
            port,
            channel,
            message,
        },
        Event::SysEx { port, data } => OutEvent::SysEx { port, data },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use tutti_plugin_types::Capacity;
    use tutti_plugin_ump::tutti_midi1::MidiChannel;
    use tutti_plugin_ump::tutti_midi1::channel_voice::NoteNumber;
    use tutti_plugin_ump::tutti_ump::midi2::{ChannelVoice, ControlValue, Velocity};
    use tutti_plugin_ump::tutti_ump::sysex7::Message as SysEx;
    use tutti_plugin_ump::tutti_ump::{Address, Message};
    use tutti_plugin_ump::tutti_units::Samples;

    use super::*;

    /// Fourteen bytes of data, which three SysEx7 packets of six carry (M2-104 section 7.7).
    const WIRE: [u8; 16] = [0xF0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 0xF7];

    fn receiver(sysex_bytes: usize) -> Receiver {
        Receiver::new(1, sysex_bytes, Semitones::new(48.0))
    }

    fn packets(group: Group) -> [Ump; 3] {
        let message = SysEx::try_from(&WIRE[..]).expect("a whole message");
        let packets: Vec<Ump> = message.packets(group).collect();
        packets.try_into().expect("three packets")
    }

    fn voice(voice: ChannelVoice) -> Ump {
        Ump::from(Message::midi2(
            Address {
                group: Group::MIN,
                channel: MidiChannel::MIN,
            },
            voice,
        ))
    }

    fn note() -> NoteNumber {
        NoteNumber::new(60).expect("a key")
    }

    /// The output of one block of `packets` on cable 0.
    fn block(receiver: &mut Receiver, packets: &[Ump]) -> Output {
        let mut output = Output::new(&Capacity::default());
        let timed = packets
            .iter()
            .map(|&packet| Timed::new(Samples::ZERO, (0, packet)));
        receiver.take(timed, Losses::ZERO, &mut output);
        output
    }

    fn messages(output: &Output) -> Vec<Vec<u8>> {
        output
            .events()
            .filter_map(|timed| match timed.value {
                OutEvent::SysEx { data, .. } => Some(data.to_vec()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_message_in_three_packets_over_two_blocks_counts_nothing() {
        let mut receiver = receiver(64);
        let [start, middle, end] = packets(Group::MIN);
        let first = block(&mut receiver, &[start, middle]);
        assert!(messages(&first).is_empty());
        assert_eq!(first.losses(), Losses::ZERO);
        let second = block(&mut receiver, &[end]);
        assert_eq!(messages(&second), [WIRE]);
        assert_eq!(second.losses(), Losses::ZERO);
        assert_eq!(receiver.losses(), Losses::ZERO);
    }

    #[test]
    fn a_message_that_breaks_off_counts_once() {
        let mut receiver = receiver(64);
        let [start, middle, end] = packets(Group::MIN);
        let on = voice(ChannelVoice::note_on(note(), Velocity::MAX));
        for packets in [&[start][..], &[on], &[middle, end], &[]] {
            assert_eq!(block(&mut receiver, packets).losses(), Losses::ZERO);
        }
        assert_eq!(receiver.losses(), Losses::lost(1));
    }

    /// A pressure on a key with no note has no event, nor has a packet of another Group.
    #[test]
    fn a_packet_with_no_event_counts_once() {
        let mut receiver = receiver(64);
        let pressure = voice(ChannelVoice::PolyPressure {
            note: note(),
            value: ControlValue::MAX,
        });
        assert_eq!(
            block(&mut receiver, &[pressure]).losses(),
            Losses::refused(1)
        );
        let other = packets(Group::new(1).expect("a Group"));
        let output = block(&mut receiver, &other);
        assert!(messages(&output).is_empty());
        assert_eq!(output.losses(), Losses::refused(3));
        assert_eq!(receiver.losses(), Losses::ZERO);
    }

    /// The room of a block is of the messages' bytes: a second message of sixteen does not fit in
    /// thirty-one.
    #[test]
    fn a_message_past_the_room_of_its_block_is_counted() {
        let mut receiver = receiver(31);
        let twice = [packets(Group::MIN), packets(Group::MIN)].concat();
        assert_eq!(messages(&block(&mut receiver, &twice)), [WIRE]);
        assert_eq!(receiver.losses(), Losses::refused(1));
    }
}
