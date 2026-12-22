//! A plugin's events as packets, checked word by word against M2-104's layout of Message Type 4 (section 7.4).

use tutti_plugin_ump::tutti_midi1::channel_voice::Message as Midi1;
use tutti_plugin_ump::tutti_midi1::control_change::ControllerNumber;
use tutti_plugin_ump::tutti_plugin_types::{OutEvent, OutNoteId};
use tutti_plugin_ump::tutti_ump::Group;
use tutti_plugin_ump::tutti_ump::translation::IgnoredInMidi2Error;
use tutti_plugin_ump::tutti_units::Velocity;
use tutti_plugin_ump::{ToUmpError, to_ump};

use crate::support::*;

fn group() -> Group {
    Group::new(5).expect("a Group")
}

fn words(event: OutEvent) -> Vec<u32> {
    to_ump(&event, group())
        .unwrap_or_else(|e| panic!("{event:?}: {e}"))
        .words()
        .to_vec()
}

fn out(message: Midi1) -> OutEvent {
    OutEvent::Midi {
        port: 1,
        channel: 2,
        message,
    }
}

/// A note has its 16-bit velocity: 1 is 0xFFFF. The port and the id are not in a packet.
#[test]
fn a_note_is_a_midi_2_note() {
    let on = OutEvent::NoteOn {
        port: 7,
        channel: 2,
        key: key(60),
        velocity: Velocity::new(1.0).expect("a velocity"),
        id: OutNoteId::new(-1000),
    };
    assert_eq!(words(on), [0x4592_3C00, 0xFFFF_0000]);
    let off = OutEvent::NoteOff {
        port: 0,
        channel: 15,
        key: key(1),
        velocity: Velocity::new(0.0).expect("a velocity"),
        id: None,
    };
    assert_eq!(words(off), [0x458F_0100, 0]);
}

/// A MIDI 1.0 message goes up (M2-104 Appendix D.3): the centre stays the centre and the top the top, and a Note On of
/// velocity 0 is a Note Off of velocity 0x8000.
#[test]
fn a_message_goes_up() {
    assert_eq!(
        words(out(Midi1::PitchBend(fourteen(0x2000)))),
        [0x45E2_0000, 0x8000_0000]
    );
    let volume = Midi1::ControlChange {
        controller: ControllerNumber::CHANNEL_VOLUME,
        value: seven(127),
    };
    assert_eq!(words(out(volume)), [0x45B2_0700, 0xFFFF_FFFF]);
    let off = Midi1::NoteOn {
        note: key(60),
        velocity: seven(0),
    };
    assert_eq!(words(out(off)), [0x4582_3C00, 0x8000_0000]);
}

/// A Data Entry is part of a run, not a message of its own, and a packet names channels 0 to 15.
#[test]
fn what_has_no_packet_is_an_error() {
    let data_entry = Midi1::ControlChange {
        controller: ControllerNumber::DATA_ENTRY_MSB,
        value: seven(1),
    };
    assert_eq!(
        to_ump(&out(data_entry), group()),
        Err(ToUmpError::Controller(IgnoredInMidi2Error::DataEntry(
            ControllerNumber::DATA_ENTRY_MSB
        )))
    );
    for channel in [16, 256] {
        let past = OutEvent::Midi {
            port: 0,
            channel,
            message: Midi1::ProgramChange(seven(1)),
        };
        assert_eq!(to_ump(&past, group()), Err(ToUmpError::Channel(channel)));
    }
}
