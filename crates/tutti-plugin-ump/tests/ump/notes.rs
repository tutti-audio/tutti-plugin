//! Notes, their velocities and ids.

use tutti_plugin_ump::Converter;
use tutti_plugin_ump::tutti_midi1::channel_voice::Message as Midi1;
use tutti_plugin_ump::tutti_midi1::control_change::ControllerNumber;
use tutti_plugin_ump::tutti_midi1::parameter_number::Rpn;
use tutti_plugin_ump::tutti_plugin_types::{Event, Expression, NoteId};
use tutti_plugin_ump::tutti_ump::function_block::GroupsSpanned;
use tutti_plugin_ump::tutti_ump::midi2::{
    Attribute, BendValue, ChannelVoice, ControlValue, Pitch, Velocity,
};
use tutti_plugin_ump::tutti_ump::{Message, Ump};
use tutti_plugin_ump::tutti_units::{self, Losses, Semitones};

use crate::support::*;

fn velocity(value: f64) -> tutti_units::Velocity {
    tutti_units::Velocity::new(value).expect("a velocity")
}

/// A velocity is its 16 bits over 0xFFFF, and a MIDI 2.0 Note On of velocity 0 is still a Note On (M2-104 section
/// 7.4.2).
#[test]
fn a_velocity_is_the_word_over_its_maximum() {
    let mut converter = converter();
    for (word, value) in [(0, 0.0), (0x8000, 32768.0 / 65535.0), (0xFFFF, 1.0)] {
        let on = m2(ChannelVoice::note_on(key(60), Velocity::new(word)));
        let events = convert(&mut converter, on);
        let [Event::NoteOn { velocity: v, .. }] = events[..] else {
            panic!("not one note on: {events:?}");
        };
        assert_eq!(v, velocity(value), "{word:#x}");
        let off = m2(ChannelVoice::note_off(key(60), Velocity::new(word)));
        let events = convert(&mut converter, off);
        let [Event::NoteOff { velocity: v, .. }] = events[..] else {
            panic!("not one note off: {events:?}");
        };
        assert_eq!(v, velocity(value), "{word:#x}");
    }
}

/// MIDI 1.0 goes up first (M2-104 Appendix D.3): 127 is the top, 64 the centre, and a Note On of velocity 0 is a Note
/// Off of velocity 0x8000 (D.3.1), of the note it releases.
#[test]
fn a_midi_1_note_is_read_as_its_midi_2_form() {
    let mut converter = converter();
    let on = |v| {
        m1(Midi1::NoteOn {
            note: key(60),
            velocity: seven(v),
        })
    };
    let note_on = |v, id| Event::NoteOn {
        port: 0,
        channel: 0,
        key: key(60),
        velocity: velocity(v),
        id: NoteId::new(id),
    };
    assert_eq!(convert(&mut converter, on(127)), [note_on(1.0, 0)]);
    assert_eq!(
        convert(&mut converter, on(64)),
        [note_on(32768.0 / 65535.0, 1)]
    );
    assert_eq!(
        convert(&mut converter, on(0)),
        [Event::NoteOff {
            port: 0,
            channel: 0,
            key: key(60),
            velocity: velocity(32768.0 / 65535.0),
            id: NoteId::new(0),
        }]
    );
}

/// An event names the port it was converted for and the packet's channel.
#[test]
fn an_event_has_the_port_and_the_channel() {
    let mut converter = converter();
    let on = Ump::from(Message::midi2(
        address(0, 9),
        ChannelVoice::note_on(key(60), Velocity::MAX),
    ));
    let events: Vec<_> = converter.convert(3, on).collect();
    assert!(
        matches!(
            events[..],
            [Event::NoteOn {
                port: 3,
                channel: 9,
                ..
            }]
        ),
        "{events:?}"
    );
}

/// Attribute #3, Pitch 7.9, tunes its one note (M2-104 section 7.4.15.3): 60.5 on key 60 is half a semitone up.
#[test]
fn an_attribute_pitch_tunes_its_own_note() {
    let mut converter = converter();
    let attributed = m2(ChannelVoice::NoteOn {
        note: key(60),
        velocity: Velocity::MAX,
        attribute: Attribute::Pitch7_9(Pitch::from_q7_9((60 << 9) | 256)),
    });
    let events = convert(&mut converter, attributed);
    let [Event::NoteOn { id: Some(id), .. }, tuned] = events[..] else {
        panic!("not a note on and a tuning: {events:?}");
    };
    assert_eq!(tuned, tuning(60, id, 0.5));
    let next = convert(&mut converter, note_on(60));
    assert!(matches!(next[..], [Event::NoteOn { .. }]), "{next:?}");
}

/// A pitch 120 semitones from the key is carried, and one further is not: the note starts, and the tuning is counted.
#[test]
fn a_pitch_past_120_semitones_is_counted() {
    let mut converter = converter();
    let on = |semitones: u16| {
        m2(ChannelVoice::NoteOn {
            note: key(0),
            velocity: Velocity::MAX,
            attribute: Attribute::Pitch7_9(Pitch::from_q7_9(semitones << 9)),
        })
    };
    let events = convert(&mut converter, on(120));
    let [Event::NoteOn { id: Some(id), .. }, tuned] = events[..] else {
        panic!("not a note on and a tuning: {events:?}");
    };
    assert_eq!(tuned, tuning(0, id, 120.0));
    assert_eq!(converter.counts().tunings, Losses::ZERO);
    let events = convert(&mut converter, on(121));
    assert!(matches!(events[..], [Event::NoteOn { .. }]), "{events:?}");
    assert_eq!(converter.counts().tunings, Losses::refused(1));
}

/// A Note Off ends the oldest note of its key, and the released note still hears its key's controllers (M2-104 section
/// 7.4.5: the notes "currently playing and previous" respond until a Detach).
#[test]
fn a_note_off_takes_the_oldest_note() {
    let mut converter = converter();
    let first = start(&mut converter, 60);
    let second = start(&mut converter, 60);
    assert_ne!(first, second);
    assert_eq!(stop(&mut converter, 60), Some(first));
    let full = Expression::Expression(tutti_units::Normalized::MAX);
    assert_eq!(
        convert(
            &mut converter,
            registered(60, Rpnc::Expression, ControlValue::MAX.get())
        ),
        [expression(60, first, full), expression(60, second, full)]
    );
    assert_eq!(stop(&mut converter, 60), Some(second));
    assert_eq!(stop(&mut converter, 60), None);
}

/// With five notes down on a key, which keeps four, every note still gets one Note Off: the dropped one's has no id,
/// which the host gives its oldest note on the key. One eviction is counted.
#[test]
fn five_down_on_a_key_are_released_once_each() {
    let mut converter = converter();
    let ids: Vec<NoteId> = (0..5).map(|_| start(&mut converter, 60)).collect();
    let offs: Vec<Option<NoteId>> = (0..5).map(|_| stop(&mut converter, 60)).collect();
    assert_eq!(
        offs,
        [Some(ids[1]), Some(ids[2]), Some(ids[3]), Some(ids[4]), None]
    );
    assert_eq!(converter.counts().notes_evicted, Losses::evicted(1));
}

/// A key struck and released again and again drops only notes that have had their Note Off, which counts no loss.
#[test]
fn a_key_struck_and_released_many_times_counts_nothing() {
    let mut converter = converter();
    for _ in 0..16 {
        let id = start(&mut converter, 60);
        assert_eq!(stop(&mut converter, 60), Some(id));
    }
    assert_eq!(converter.counts().notes_evicted, Losses::ZERO);
}

/// Ids are distinct across ports and Groups, and a `clear` forgets the notes, the per-note values and the sensitivity
/// without giving an id again or resetting the counts.
#[test]
fn ids_go_on_across_ports_groups_and_clear() {
    let groups = GroupsSpanned::new(2).expect("two Groups");
    let mut converter = Converter::new(groups, Semitones::new(48.0));
    let on = |group, note| {
        Ump::from(Message::midi2(
            address(group, 0),
            ChannelVoice::note_on(key(note), Velocity::MAX),
        ))
    };
    let id = |events: &[Event<'_>]| match events {
        [Event::NoteOn { id: Some(id), .. }] => id.get(),
        other => panic!("not one note on: {other:?}"),
    };
    let mut ids = vec![
        id(&convert(&mut converter, on(0, 60))),
        id(&converter.convert(1, on(1, 60)).collect::<Vec<_>>()),
    ];
    let range = m2(ChannelVoice::RegisteredController {
        controller: Rpn::SENSITIVITY_OF_PER_NOTE_PITCH_BEND,
        value: ControlValue::new(2 << 25),
    });
    convert(&mut converter, range);
    convert(&mut converter, registered(61, Rpnc::Volume, 0));
    converter.convert(0, Ump::masked([0x10F8_0000, 0, 0, 0]));
    converter.clear();
    assert_eq!(stop(&mut converter, 60), None, "the notes are forgotten");
    ids.push(id(&convert(&mut converter, on(0, 60))));
    ids.push(id(&convert(&mut converter, on(0, 61))));
    assert_eq!(ids, [0, 1, 2, 3]);
    let events = convert(&mut converter, bend(61, BendValue::MAX));
    assert_eq!(events, [tuning(61, NoteId::new(3).expect("an id"), 48.0)]);
    assert_eq!(converter.counts().not_channel_voice, Losses::refused(1));
}

/// Notes are counted and not keys: a key struck twice has a note down until both are released.
#[test]
fn a_note_is_down_until_its_note_off() {
    let mut converter = converter();
    assert!(!converter.has_notes_down());
    start(&mut converter, 60);
    start(&mut converter, 60);
    stop(&mut converter, 60);
    assert!(converter.has_notes_down());
    stop(&mut converter, 60);
    assert!(!converter.has_notes_down());
}

/// The fifth note of a key forgets the first, which then has no Note Off of its own to wait for.
#[test]
fn a_note_forgotten_for_room_is_not_left_down() {
    let mut converter = converter();
    for _ in 0..5 {
        start(&mut converter, 60);
    }
    for _ in 0..4 {
        assert!(converter.has_notes_down());
        stop(&mut converter, 60);
    }
    assert!(!converter.has_notes_down());
}

/// A `clear` and the Channel Mode messages that release the notes leave none down, with the damper pedal (CC 64) down
/// or not.
#[test]
fn no_note_is_down_after_a_clear_or_a_channel_mode_message() {
    let change = |controller, value| {
        m2(ChannelVoice::control_change(
            ControllerNumber::new(controller).expect("a controller"),
            ControlValue::new(value),
        ))
    };
    for pedal in [0, u32::MAX] {
        for controller in [120, 123, 124, 125, 126, 127] {
            let mut converter = converter();
            start(&mut converter, 60);
            start(&mut converter, 72);
            converter.convert(0, change(64, pedal));
            converter.convert(0, change(controller, 0));
            assert!(!converter.has_notes_down(), "CC {controller}");
        }
        let mut converter = converter();
        start(&mut converter, 60);
        converter.convert(0, change(64, pedal));
        converter.clear();
        assert!(!converter.has_notes_down());
    }
}
