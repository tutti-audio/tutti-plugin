//! The messages of a channel: what goes down to MIDI 1.0 and what the Channel Mode messages do to the notes.

use tutti_plugin_ump::tutti_midi1::channel_voice::Message as Midi1;
use tutti_plugin_ump::tutti_midi1::control_change::ControllerNumber;
use tutti_plugin_ump::tutti_midi1::parameter_number::{Nrpn, Rpn};
use tutti_plugin_ump::tutti_plugin_types::{Event, Expression};
use tutti_plugin_ump::tutti_ump::midi2::{Bank, BendValue, ChannelVoice, ControlValue};
use tutti_plugin_ump::tutti_units::{Normalized, Velocity};

use crate::support::*;

fn change(controller: u8, value: u32) -> ChannelVoice {
    ChannelVoice::control_change(
        ControllerNumber::new(controller).expect("a controller"),
        ControlValue::new(value),
    )
}

/// A Registered or Assignable Controller is four Control Changes: the two selects, then Data Entry MSB and LSB
/// (M2-104 Appendix D.2.3). RPN 0/0 of 2 semitones is 2 << 25.
#[test]
fn a_controller_of_a_parameter_is_four_control_changes() {
    let mut converter = converter();
    let range = ChannelVoice::RegisteredController {
        controller: Rpn::PITCH_BEND_SENSITIVITY,
        value: ControlValue::new(2 << 25),
    };
    assert_eq!(
        convert(&mut converter, m2(range)),
        [cc(101, 0), cc(100, 0), cc(6, 2), cc(38, 0)]
    );
    let assignable = ChannelVoice::AssignableController {
        controller: Nrpn::new(seven(1), seven(2)),
        value: ControlValue::MAX,
    };
    assert_eq!(
        convert(&mut converter, m2(assignable)),
        [cc(99, 1), cc(98, 2), cc(6, 127), cc(38, 127)]
    );
}

/// A Program Change with a bank is Bank Select MSB, LSB and the Program Change (M2-104 Appendix D.2.4).
#[test]
fn a_program_change_sends_its_bank_first() {
    let mut converter = converter();
    let program = |bank| {
        m2(ChannelVoice::ProgramChange {
            program: seven(9),
            bank,
        })
    };
    let bank = Bank {
        msb: seven(3),
        lsb: seven(4),
    };
    assert_eq!(
        convert(&mut converter, program(Some(bank))),
        [cc(0, 3), cc(32, 4), midi(Midi1::ProgramChange(seven(9)))]
    );
    assert_eq!(
        convert(&mut converter, program(None)),
        [midi(Midi1::ProgramChange(seven(9)))]
    );
}

/// The other channel messages keep their top bits (M2-115 section 3.4).
#[test]
fn a_channel_message_goes_down() {
    let mut converter = converter();
    let cases = [
        (change(7, 0x8000_0000), cc(7, 64)),
        (
            ChannelVoice::ChannelPressure(ControlValue::MAX),
            midi(Midi1::ChannelPressure(seven(127))),
        ),
        (
            ChannelVoice::PitchBend(BendValue::CENTER),
            midi(Midi1::PitchBend(fourteen(0x2000))),
        ),
    ];
    for (voice, expected) in cases {
        assert_eq!(convert(&mut converter, m2(voice)), [expected], "{voice:?}");
    }
}

/// A MIDI 1.0 message comes out as it went in, the Control Changes that are parts of a run among them (M2-104
/// Appendix D.3.3: they do not translate alone).
#[test]
fn a_midi_1_message_is_unchanged() {
    let mut converter = converter();
    let changes = [0, 6, 32, 38, 98, 99, 100, 101, 1, 7].map(|controller| Midi1::ControlChange {
        controller: ControllerNumber::new(controller).expect("a controller"),
        value: seven(100),
    });
    let others = [
        Midi1::PitchBend(fourteen(0x1234)),
        Midi1::ChannelPressure(seven(5)),
        Midi1::ProgramChange(seven(9)),
    ];
    for message in changes.into_iter().chain(others) {
        assert_eq!(convert(&mut converter, m1(message)), [midi(message)]);
    }
    assert_eq!(converter.counts().controllers.refused, 0);
}

/// Reset All Controllers resets each note's polyphonic pressure and no other per-note controller (RP-015; M2-104
/// Appendix B.2).
#[test]
fn reset_all_controllers_zeroes_only_the_pressure() {
    let mut converter = converter();
    let pressed = start(&mut converter, 60);
    start(&mut converter, 61);
    convert(&mut converter, pressure(60, u32::MAX));
    convert(&mut converter, registered(60, Rpnc::Pan, u32::MAX));
    convert(&mut converter, registered(61, Rpnc::Volume, 0));
    let zero = Expression::Pressure(Normalized::MIN);
    assert_eq!(
        convert(&mut converter, m2(change(121, 0))),
        [cc(121, 0), expression(60, pressed, zero)]
    );
}

/// All Sound Off, All Notes Off and the mode messages, which imply it (MIDI 1.0, Channel Mode Messages), release each
/// note that is down; Local Control does not. A note struck after has its own id.
#[test]
fn a_channel_mode_message_releases_the_notes_that_are_down() {
    for controller in [120, 123, 124, 125, 126, 127] {
        let mut converter = converter();
        let released = start(&mut converter, 60);
        assert_eq!(stop(&mut converter, 60), Some(released));
        let first = start(&mut converter, 60);
        let second = start(&mut converter, 72);
        let off = |note, id| Event::NoteOff {
            port: 0,
            channel: 0,
            key: key(note),
            velocity: Velocity::new(0.5).expect("a velocity"),
            id: Some(id),
        };
        assert_eq!(convert(&mut converter, m2(change(122, 0))), [cc(122, 0)]);
        assert_eq!(
            convert(&mut converter, m2(change(controller, 0))),
            [cc(controller, 0), off(60, first), off(72, second)],
            "CC {controller}"
        );
        let next = start(&mut converter, 60);
        assert_eq!(stop(&mut converter, 60), Some(next), "CC {controller}");
    }
}
