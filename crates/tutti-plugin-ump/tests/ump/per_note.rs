//! Per-note controllers, bend and management.

use tutti_plugin_ump::tutti_midi1::parameter_number::Rpn;
use tutti_plugin_ump::tutti_plugin_types::{Event, Expression};
use tutti_plugin_ump::tutti_ump::midi2::{
    BendValue, ChannelVoice, ControlValue, PerNoteManagement, Pitch,
};
use tutti_plugin_ump::tutti_units::{Amplitude, Normalized, Pan};

use crate::support::*;

const CENTRE: u32 = 0x8000_0000;
const TOP: u32 = u32::MAX;

fn normalized(value: f64) -> Normalized {
    Normalized::new(value).expect("a normalized value")
}

fn pan(value: f64) -> Expression {
    Expression::Pan(Pan::new(value).expect("a pan"))
}

fn amplitude(value: f64) -> Expression {
    Expression::Volume(Amplitude::new(value).expect("an amplitude"))
}

/// Values told of a key with no note are the next note's, after its Note On (M2-104 section 7.4.15.2).
#[test]
fn a_value_told_before_a_note_follows_its_note_on() {
    let mut converter = converter();
    assert_eq!(convert(&mut converter, registered(60, Rpnc::Pan, TOP)), []);
    assert_eq!(convert(&mut converter, pressure(60, TOP)), []);
    let events = convert(&mut converter, note_on(60));
    let [Event::NoteOn { id: Some(id), .. }, first, second] = events[..] else {
        panic!("not a note on and two expressions: {events:?}");
    };
    assert_eq!(first, expression(60, id, pan(1.0)));
    assert_eq!(
        second,
        expression(60, id, Expression::Pressure(Normalized::MAX))
    );
}

/// The amplitude a Volume of the word `value` gives a note.
fn volume_of(value: u32) -> f64 {
    let mut converter = converter();
    let id = start(&mut converter, 60);
    let events = convert(&mut converter, registered(60, Rpnc::Volume, value));
    let [
        Event::NoteExpression {
            expression: Expression::Volume(volume),
            id: of,
            ..
        },
    ] = events[..]
    else {
        panic!("not one volume: {events:?}");
    };
    assert_eq!(of, Some(id));
    volume.get()
}

/// M2-125's drum map profile gives a per-note Volume as 40 log10 x dB: the top is 0 dB, 0xC104_1041 is its Table 7's
/// -4.9 dB, half is -12.04 dB, and zero is silence.
#[test]
fn a_volume_follows_the_drum_map_curve() {
    let db = |amplitude: f64| 20.0 * amplitude.log10();
    assert_eq!(volume_of(TOP), 1.0);
    let table = db(volume_of(0xC104_1041));
    assert!((table - -4.9).abs() < 0.05, "{table}");
    let half = db(volume_of(CENTRE));
    assert!((half - -12.04).abs() < 0.005, "{half}");
    assert_eq!(volume_of(0), 0.0);
}

/// Pan is centred on 0x8000_0000, exactly; Brightness puts that centre at 0.5; Expression and Vibrato run from none.
#[test]
fn a_controllers_ends_and_centre_are_the_expressions() {
    let bright = |x| Expression::Brightness(normalized(x));
    let expressed = |x| Expression::Expression(normalized(x));
    let vibrato = |x| Expression::Vibrato(normalized(x));
    let cases: [(Rpnc, u32, Expression); 10] = [
        (Rpnc::Pan, 0, pan(-1.0)),
        (Rpnc::Pan, CENTRE, pan(0.0)),
        (Rpnc::Pan, TOP, pan(1.0)),
        (Rpnc::SoundController5, 0, bright(0.0)),
        (Rpnc::SoundController5, CENTRE, bright(0.5)),
        (Rpnc::SoundController5, TOP, bright(1.0)),
        (Rpnc::Expression, 0, expressed(0.0)),
        (Rpnc::Expression, TOP, expressed(1.0)),
        (Rpnc::SoundController8, 0, vibrato(0.0)),
        (Rpnc::SoundController8, TOP, vibrato(1.0)),
    ];
    let mut converter = converter();
    let id = start(&mut converter, 60);
    for (controller, value, expected) in cases {
        assert_eq!(
            convert(&mut converter, registered(60, controller, value)),
            [expression(60, id, expected)],
            "{controller:?} {value:#x}"
        );
    }
}

/// Polyphonic Pressure reaches each note of its key.
#[test]
fn a_pressure_reaches_each_note_of_the_key() {
    let mut converter = converter();
    let first = start(&mut converter, 60);
    let second = start(&mut converter, 60);
    start(&mut converter, 61);
    let full = Expression::Pressure(Normalized::MAX);
    assert_eq!(
        convert(&mut converter, pressure(60, TOP)),
        [expression(60, first, full), expression(60, second, full)]
    );
}

/// A sensitivity of `semitones` semitones, Q7.25, as RPN 0/7 (M2-104 section 7.4.13).
fn sensitivity(semitones: u32) -> ChannelVoice {
    ChannelVoice::RegisteredController {
        controller: Rpn::SENSITIVITY_OF_PER_NOTE_PITCH_BEND,
        value: ControlValue::new(semitones << 25),
    }
}

/// A Per-Note Pitch Bend is over the sensitivity, from the note's pitch (M2-104 sections 7.4.13 and 7.4.15): the
/// converter's 48 semitones until RPN 0/7, which retunes the bent notes; a Pitch 7.25 (Registered Per-Note Controller
/// #3) is what it then bends.
#[test]
fn a_bend_is_over_the_sensitivity_from_the_notes_pitch() {
    let mut converter = converter();
    let id = start(&mut converter, 60);
    for (value, semitones) in [
        (BendValue::MAX, 48.0),
        (BendValue::CENTER, 0.0),
        (BendValue::MIN, -48.0),
    ] {
        assert_eq!(
            convert(&mut converter, bend(60, value)),
            [tuning(60, id, semitones)]
        );
    }
    assert_eq!(
        convert(&mut converter, m2(sensitivity(2))),
        [tuning(60, id, -2.0)]
    );
    assert_eq!(
        convert(&mut converter, bend(60, BendValue::MAX)),
        [tuning(60, id, 2.0)]
    );
    // 61.5 in Q7.25.
    let pitch = Pitch::from_q7_25((61 << 25) | (1 << 24));
    assert_eq!(
        convert(
            &mut converter,
            registered(60, Rpnc::Pitch7_25, pitch.q7_25())
        ),
        [tuning(60, id, 3.5)]
    );
}

/// A Relative RPN 0/7 is the sensitivity's too (M2-104 section 7.4.8): 48 semitones less 46 semitones of Q7.25 is 2.
#[test]
fn a_relative_sensitivity_is_applied() {
    let mut converter = converter();
    let id = start(&mut converter, 60);
    convert(&mut converter, bend(60, BendValue::MAX));
    let less = ChannelVoice::RelativeRegisteredController {
        controller: Rpn::SENSITIVITY_OF_PER_NOTE_PITCH_BEND,
        data: -(46 << 25),
    };
    assert_eq!(convert(&mut converter, m2(less)), [tuning(60, id, 2.0)]);
    assert_eq!(converter.counts().controllers.refused, 0);
}

fn manage(note: u8, management: PerNoteManagement) -> ChannelVoice {
    management.voice(key(note))
}

/// A Per-Note Management Reset returns what was sent for the key, and only that, to its neutral (M2-104 section
/// 7.4.5): each kind sent since the last reset.
#[test]
fn a_reset_sends_the_neutral_of_each_kind_sent() {
    let mut converter = converter();
    let id = start(&mut converter, 60);
    let reset = m2(manage(60, PerNoteManagement::Reset));
    assert_eq!(convert(&mut converter, reset), []);
    convert(&mut converter, registered(60, Rpnc::Volume, CENTRE));
    convert(&mut converter, registered(60, Rpnc::Pan, TOP));
    assert_eq!(
        convert(&mut converter, reset),
        [
            expression(60, id, amplitude(1.0)),
            expression(60, id, pan(0.0))
        ]
    );
    assert_eq!(convert(&mut converter, reset), [], "nothing since");
    for controller in [
        Rpnc::Volume,
        Rpnc::Pan,
        Rpnc::SoundController8,
        Rpnc::Expression,
        Rpnc::SoundController5,
    ] {
        convert(&mut converter, registered(60, controller, CENTRE));
    }
    convert(&mut converter, bend(60, BendValue::MAX));
    convert(&mut converter, pressure(60, TOP));
    assert_eq!(
        convert(&mut converter, reset),
        [
            expression(60, id, amplitude(1.0)),
            expression(60, id, pan(0.0)),
            tuning(60, id, 0.0),
            expression(60, id, Expression::Vibrato(normalized(0.0))),
            expression(60, id, Expression::Expression(normalized(1.0))),
            expression(60, id, Expression::Brightness(normalized(0.5))),
            expression(60, id, Expression::Pressure(normalized(0.0))),
        ]
    );
}

/// After a Detach, with or without a Reset, the key's notes hear no more, and the next note is its own (M2-104 section
/// 7.4.5: Detach runs first). With the Reset the next note starts with nothing stored.
#[test]
fn a_detached_note_hears_nothing() {
    for (management, stored) in [
        (PerNoteManagement::Detach, Some(pan(1.0))),
        (PerNoteManagement::DetachAndReset, None),
    ] {
        let mut converter = converter();
        let old = start(&mut converter, 60);
        convert(&mut converter, registered(60, Rpnc::Pan, TOP));
        let detach = m2(manage(60, management));
        assert_eq!(convert(&mut converter, detach), [], "{management:?}");
        assert_eq!(
            convert(&mut converter, pressure(60, TOP)),
            [],
            "{management:?}"
        );
        let events = convert(&mut converter, note_on(60));
        let Event::NoteOn { id: Some(new), .. } = events[0] else {
            panic!("not a note on: {events:?}");
        };
        assert_ne!(new, old);
        let full = Expression::Pressure(Normalized::MAX);
        let mut expected: Vec<_> = stored.iter().map(|&e| expression(60, new, e)).collect();
        // The pressure was told after the management, so it is the new note's either way.
        expected.push(expression(60, new, full));
        assert_eq!(events[1..], expected, "{management:?}");
        assert_eq!(
            convert(&mut converter, registered(60, Rpnc::Pan, CENTRE)),
            [expression(60, new, pan(0.0))]
        );
    }
}
