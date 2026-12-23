//! A plugin's events as packets, checked word by word against M2-104's layout of Message Type 4 (section 7.4).

use tutti_plugin_ump::tutti_midi1::channel_voice::Message as Midi1;
use tutti_plugin_ump::tutti_midi1::control_change::ControllerNumber;
use tutti_plugin_ump::tutti_plugin_types::{Expression, OutEvent, OutNoteId};
use tutti_plugin_ump::tutti_ump::Group;
use tutti_plugin_ump::tutti_ump::translation::IgnoredInMidi2Error;
use tutti_plugin_ump::tutti_units::{Amplitude, Normalized, Pan, Semitones, Velocity};
use tutti_plugin_ump::{ToUmpError, to_ump};

use crate::support::*;

fn group() -> Group {
    Group::new(5).expect("a Group")
}

fn words(event: OutEvent<'_>) -> Vec<u32> {
    to_ump(&event, group())
        .unwrap_or_else(|e| panic!("{event:?}: {e}"))
        .flat_map(|packet| packet.words().to_vec())
        .collect()
}

/// An expression on key 60 of channel 2.
fn expression(expression: Expression) -> OutEvent<'static> {
    OutEvent::NoteExpression {
        port: 0,
        channel: Some(2),
        key: Some(key(60)),
        id: None,
        expression,
    }
}

fn error(event: OutEvent<'_>) -> ToUmpError {
    match to_ump(&event, group()) {
        Ok(_) => panic!("{event:?} has packets"),
        Err(error) => error,
    }
}

fn out(message: Midi1) -> OutEvent<'static> {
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
        error(out(data_entry)),
        ToUmpError::Controller(IgnoredInMidi2Error::DataEntry(
            ControllerNumber::DATA_ENTRY_MSB
        ))
    );
    for channel in [16, 256] {
        let past = OutEvent::Midi {
            port: 0,
            channel,
            message: Midi1::ProgramChange(seven(1)),
        };
        assert_eq!(error(past), ToUmpError::Channel(channel));
    }
}

/// A SysEx message is SysEx7 packets (M2-104, 7.7): Message Type 3, six of its bytes a packet without `F0` and `F7`,
/// the first marked as the start and the last as the end.
#[test]
fn a_sysex_message_is_sysex7_packets() {
    let data = [0xF0, 0x7D, 1, 2, 3, 4, 5, 6, 0xF7];
    let event = OutEvent::SysEx {
        port: 3,
        data: &data,
    };
    assert_eq!(to_ump(&event, group()).expect("packets").len(), 2);
    assert_eq!(
        words(event),
        [0x3516_7D01, 0x0203_0405, 0x3531_0600, 0x0000_0000]
    );
    for bad in [&[0x7D, 0xF7][..], &[0xF0, 0x7D], &[0xF0, 0x80, 0xF7]] {
        let event = OutEvent::SysEx { port: 0, data: bad };
        assert!(matches!(error(event), ToUmpError::SysEx(_)), "{bad:?}");
    }
}

/// Each expression is the per-note message of its controller (M2-104, Table 22): Message Type 4, status 0 for a
/// Registered Per-Note Controller and A for Poly Pressure, the value scaled to 32 bits. A volume is the square of its
/// value, and a pitch is Q7.25 (7.4.15.2).
#[test]
fn an_expression_is_a_per_note_message() {
    let n = |value| Normalized::new(value).expect("a value");
    let cases = [
        (
            Expression::Volume(Amplitude::new(1.0).expect("an amplitude")),
            [0x4502_3C07, 0xFFFF_FFFF],
        ),
        (
            Expression::Pan(Pan::new(-1.0).expect("a pan")),
            [0x4502_3C0A, 0],
        ),
        (
            Expression::Tuning(Semitones::new(0.5)),
            [0x4502_3C03, 0x7900_0000],
        ),
        (Expression::Vibrato(n(1.0)), [0x4502_3C4D, 0xFFFF_FFFF]),
        (Expression::Expression(n(0.0)), [0x4502_3C0B, 0]),
        (Expression::Brightness(n(0.5)), [0x4502_3C4A, 0x8000_0000]),
        (Expression::Pressure(n(1.0)), [0x45A2_3C00, 0xFFFF_FFFF]),
    ];
    for (value, expected) in cases {
        assert_eq!(words(expression(value)), expected, "{value:?}");
    }
}

/// An expression with no channel or key names no one note, and a value the message cannot carry is not clamped.
#[test]
fn an_expression_with_no_packet_is_an_error() {
    let tuning = Expression::Tuning(Semitones::new(1.0));
    for (channel, key_of) in [(None, Some(key(60))), (Some(0), None), (None, None)] {
        let event = OutEvent::NoteExpression {
            port: 0,
            channel,
            key: key_of,
            id: OutNoteId::new(4),
            expression: tuning,
        };
        assert_eq!(error(event), ToUmpError::NoNote);
    }
    for value in [
        Expression::Volume(Amplitude::new(2.0).expect("an amplitude")),
        // Key 60 and 68 semitones is 128, one past the last pitch.
        Expression::Tuning(Semitones::new(68.0)),
        Expression::Tuning(Semitones::new(-61.0)),
    ] {
        assert_eq!(
            error(expression(value)),
            ToUmpError::OutOfRange,
            "{value:?}"
        );
    }
}
