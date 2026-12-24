//! Universal MIDI Packets through `tutti-plugin-ump`'s converter into the host, checked against what the test plugin
//! records it was given. The expression's figures are the formats' own: tuning is CLAP's semitones (`events.h`) and
//! VST 3's semitones / 240 + 0.5 (`ivstnoteexpression.h`).

use tutti_plugin_types::Event;
use tutti_plugin_ump::Converter;
use tutti_plugin_ump::tutti_ump::function_block::GroupsSpanned;
use tutti_plugin_ump::tutti_ump::midi2::{Attribute, BendValue, ChannelVoice, Pitch, Velocity};
use tutti_plugin_ump::tutti_ump::{Address, Group, Message, Ump};
use tutti_shared_plugin::transcript::note_address;
use tutti_units::{Losses, Semitones};

use crate::Format;
use crate::cases::{Case, Ctx};
use crate::events::{Seen, address, heard, key, push, run, start};
use crate::process::end;

/// The cases of the converter.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    // An Audio Unit is given packets, so there is nothing to convert for it: `events` checks them.
    if format == Format::Au {
        return Vec::new();
    }
    vec![(
        "converted_packets_arrive_with_one_id_per_note",
        converted_packets_arrive,
    )]
}

/// Two notes, the first tuned by its Note On's attribute and the second bent to the top of 48 semitones: the plugin is
/// given each note, its tuning and its release under one id of its own.
fn converted_packets_arrive(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start(ctx, 0);
    let mut converter = Converter::new(GroupsSpanned::MIN, Semitones::new(48.0));
    let attributed = ChannelVoice::NoteOn {
        note: key(60),
        velocity: Velocity::MAX,
        attribute: Attribute::Pitch7_9(Pitch::from_q7_9((60 << 9) | 256)),
    };
    let packets = [
        attributed,
        ChannelVoice::note_on(key(64), Velocity::MAX),
        ChannelVoice::PerNotePitchBend {
            note: key(64),
            value: BendValue::MAX,
        },
        ChannelVoice::note_off(key(60), Velocity::MIN),
        ChannelVoice::note_off(key(64), Velocity::MIN),
    ];
    for (at, voice) in (0..).zip(packets) {
        let to = Address {
            group: Group::MIN,
            channel: tutti_midi1::MidiChannel::MIN,
        };
        let events: &[Event<'_>] = converter.convert(0, Ump::from(Message::midi2(to, voice)));
        for &event in events {
            push(&mut processor, at, event);
        }
    }
    run(&mut processor);
    let tuning = |note, semitones: f64, id, at| {
        let (value, to) = match ctx.format {
            Format::Clap => (semitones, address(note)),
            // A VST 3 note expression names no channel or key.
            Format::Vst3 => (semitones / 240.0 + 0.5, note_address(0, 0, 0)),
            Format::Au => unreachable!("no case of an Audio Unit's"),
        };
        Seen::Expression(2, value, to, id, at)
    };
    assert_eq!(
        heard(&mut controller),
        [
            Seen::Note(true, address(60), 0, 0, 1.0),
            tuning(60, 0.5, 0, 0),
            Seen::Note(true, address(64), 1, 1, 1.0),
            tuning(64, 48.0, 1, 2),
            Seen::Note(false, address(60), 0, 3, 0.0),
            Seen::Note(false, address(64), 1, 4, 0.0),
        ]
    );
    assert_eq!(processor.counts().input_events_dropped, Losses::ZERO);
    end(controller, processor);
}
