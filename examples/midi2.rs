//! Turns MIDI 2.0 messages into events for a plugin.
//!
//! ```bash
//! cargo run --example midi2
//! ```
//!
//! It plays one note, bends the pitch of that note alone, and releases it. No plugin is needed: the example prints the
//! events a plugin would be sent.

use tutti_plugin::midi::MidiChannel;
use tutti_plugin::midi::channel_voice::NoteNumber;
use tutti_plugin::ump::Converter;
use tutti_plugin::ump::tutti_ump::function_block::GroupsSpanned;
use tutti_plugin::ump::tutti_ump::midi2::{Attribute, BendValue, ChannelVoice, Velocity};
use tutti_plugin::ump::tutti_ump::{Address, Group, Message, Ump};
use tutti_plugin::units::Semitones;

fn main() {
    // A full pitch bend moves a note by 48 semitones, unless the MIDI device says otherwise.
    let bend_range = Semitones::new(48.0);
    let mut converter = Converter::new(GroupsSpanned::MIN, bend_range);

    let note = NoteNumber::new(60).unwrap();
    let messages = [
        ChannelVoice::NoteOn {
            note,
            velocity: Velocity::MAX,
            attribute: Attribute::NoAttributeData,
        },
        ChannelVoice::PerNotePitchBend {
            note,
            value: BendValue::MAX,
        },
        ChannelVoice::NoteOff {
            note,
            velocity: Velocity::CENTER,
            attribute: Attribute::NoAttributeData,
        },
    ];

    let address = Address {
        group: Group::new(0).unwrap(),
        channel: MidiChannel::new(0).unwrap(),
    };
    for message in messages {
        // A real app gets these packets from its MIDI input.
        let packet = Ump::from(Message::midi2(address, message));

        // One message can become several events.
        for event in converter.convert(0, packet) {
            // A real app sends each event to the plugin with `Processor::push_event`.
            println!("{event:?}");
        }
    }
}
