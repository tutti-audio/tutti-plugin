//! What becomes no event, and where it is counted.

use tutti_plugin_ump::Counts;
use tutti_plugin_ump::tutti_midi1::channel_voice::Message as Midi1;
use tutti_plugin_ump::tutti_midi1::control_change::ControllerNumber;
use tutti_plugin_ump::tutti_midi1::parameter_number::{Nrpn, Rpn};
use tutti_plugin_ump::tutti_plugin_types::Event;
use tutti_plugin_ump::tutti_ump::midi2::{Attribute, ChannelVoice, ControlValue, Pitch, Velocity};
use tutti_plugin_ump::tutti_ump::{Message, Ump};
use tutti_plugin_ump::tutti_units::Losses;

use crate::support::*;

/// The counts after `packet`, which gives no event.
fn counted(packet: Ump) -> Counts {
    let mut converter = converter();
    assert_eq!(convert(&mut converter, packet), [], "{packet:?}");
    converter.counts()
}

/// One refusal in the field `field` names, and no other.
fn one(field: fn(&mut Counts) -> &mut Losses) -> Counts {
    let mut counts = Counts::default();
    *field(&mut counts) = Losses::refused(1);
    counts
}

/// System, SysEx, Utility, Stream, Flex and data packets are no channel voice message, nor is one that decodes to
/// nothing.
#[test]
fn a_packet_that_is_no_channel_voice_message_is_counted() {
    for words in [
        [0x10F8_0000, 0],
        [0x3001_7E00, 0],
        [0x0000_0000, 0],
        [0xF000_0101, 0],
        [0xD010_0000, 50_000_000],
        [0x5001_0100, 0],
        // A reserved message type, and a status the MIDI 2.0 channel voice messages do not define.
        [0x6000_0000, 0],
        [0x4070_0000, 0],
    ] {
        let packet = Ump::masked([words[0], words[1], 0, 0]);
        assert_eq!(
            counted(packet),
            one(|c| &mut c.not_channel_voice),
            "{packet:?}"
        );
    }
}

/// A converter of one Group takes no other, of either protocol.
#[test]
fn a_group_past_the_converters_is_counted() {
    let data_entry = Midi1::ControlChange {
        controller: ControllerNumber::DATA_ENTRY_MSB,
        value: seven(1),
    };
    for packet in [
        Ump::from(Message::midi2(
            address(1, 0),
            ChannelVoice::note_on(key(60), Velocity::MAX),
        )),
        Ump::from(Message::midi1(address(1, 0), data_entry)),
    ] {
        assert_eq!(counted(packet), one(|c| &mut c.group), "{packet:?}");
    }
}

/// The per-note controllers with no expression, the reserved and assignable ones, the relative controllers but RPN
/// 0/7, and the Control Changes a MIDI 2.0 receiver ignores (M2-104 section 7.4.6).
#[test]
fn a_controller_with_no_event_is_counted() {
    let mut packets = vec![
        // Registered Per-Note Controller 4, which Appendix A reserves, and an assignable one.
        Ump::masked([0x4000_3C04, 1, 0, 0]),
        Ump::masked([0x4010_3C07, 1, 0, 0]),
        m2(ChannelVoice::RelativeRegisteredController {
            controller: Rpn::PITCH_BEND_SENSITIVITY,
            data: 1,
        }),
        m2(ChannelVoice::RelativeAssignableController {
            controller: Nrpn::new(seven(0), seven(7)),
            data: 1,
        }),
    ];
    packets.extend(
        [
            Rpnc::Modulation,
            Rpnc::Breath,
            Rpnc::Balance,
            Rpnc::SoundController1,
            Rpnc::SoundController2,
            Rpnc::SoundController3,
            Rpnc::SoundController4,
            Rpnc::SoundController6,
            Rpnc::SoundController7,
            Rpnc::SoundController9,
            Rpnc::SoundController10,
            Rpnc::Effects1Depth,
            Rpnc::Effects2Depth,
            Rpnc::Effects3Depth,
            Rpnc::Effects4Depth,
            Rpnc::Effects5Depth,
        ]
        .map(|controller| registered(60, controller, 1)),
    );
    packets.extend([0, 6, 32, 38, 98, 99, 100, 101].map(|controller| {
        m2(ChannelVoice::control_change(
            ControllerNumber::new(controller).expect("a controller"),
            ControlValue::MAX,
        ))
    }));
    for packet in packets {
        assert_eq!(counted(packet), one(|c| &mut c.controllers), "{packet:?}");
    }
}

/// A Note On's attribute but Pitch 7.9, and any attribute of a Note Off, is counted; the note goes.
#[test]
fn an_attribute_is_counted_and_the_note_goes() {
    let mut converter = converter();
    let on = m2(ChannelVoice::NoteOn {
        note: key(60),
        velocity: Velocity::MAX,
        attribute: Attribute::ManufacturerSpecific(1),
    });
    let events = convert(&mut converter, on);
    assert!(matches!(events[..], [Event::NoteOn { .. }]), "{events:?}");
    assert_eq!(converter.counts(), one(|c| &mut c.attributes));
    let off = m2(ChannelVoice::NoteOff {
        note: key(60),
        velocity: Velocity::MAX,
        attribute: Attribute::Pitch7_9(Pitch::from_q7_9(61 << 9)),
    });
    let events = convert(&mut converter, off);
    assert!(matches!(events[..], [Event::NoteOff { .. }]), "{events:?}");
    assert_eq!(converter.counts().attributes, Losses::refused(2));
}
