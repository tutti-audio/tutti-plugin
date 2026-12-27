//! The largest packets' worth of events, converted with the allocator refusing to allocate or free.

use assert_no_alloc::assert_no_alloc;
use tutti_plugin_ump::tutti_midi1::control_change::ControllerNumber;
use tutti_plugin_ump::tutti_midi1::parameter_number::Rpn;
use tutti_plugin_ump::tutti_plugin_types::{Event, Expression};
use tutti_plugin_ump::tutti_ump::Ump;
use tutti_plugin_ump::tutti_ump::midi2::{
    BendValue, ChannelVoice, ControlValue, PerNoteManagement,
};
use tutti_plugin_ump::{Converter, MAX_EVENTS};

use crate::support::*;

/// The number of events of `packet`, converted with no allocation.
fn len(converter: &mut Converter, packet: Ump) -> usize {
    let len = assert_no_alloc(|| converter.convert(0, packet).len());
    assert!(len <= MAX_EVENTS);
    len
}

/// The events of `packet` and how many of them are a Pressure, converted with no allocation.
fn pressures(converter: &mut Converter, packet: Ump) -> (usize, usize) {
    assert_no_alloc(|| {
        let events = converter.convert(0, packet);
        let pressed = |event: &&Event<'_>| {
            matches!(
                event,
                Event::NoteExpression {
                    expression: Expression::Pressure(_),
                    ..
                }
            )
        };
        (events.len(), events.filter(|event| pressed(&event)).count())
    })
}

/// Every key of a channel with four notes, each with every kind of value: a sensitivity retunes 512 notes, and a Reset
/// All Controllers and an All Notes Off give 512 events after their Control Change.
#[test]
fn a_full_channel_allocates_nothing() {
    let mut converter = converter();
    let controllers = [
        Rpnc::Volume,
        Rpnc::Pan,
        Rpnc::Expression,
        Rpnc::SoundController5,
        Rpnc::SoundController8,
    ];
    for note in 0..128 {
        for controller in controllers {
            len(&mut converter, registered(note, controller, 1));
        }
        len(&mut converter, pressure(note, 1));
        len(&mut converter, bend(note, BendValue::MAX));
        for _ in 0..4 {
            // The Note On, the six stored values and the tuning the bend gives.
            assert_eq!(len(&mut converter, note_on(note)), 8);
        }
    }
    let change = |controller| {
        m2(ChannelVoice::control_change(
            ControllerNumber::new(controller).expect("a controller"),
            ControlValue::MIN,
        ))
    };
    let range = m2(ChannelVoice::RegisteredController {
        controller: Rpn::SENSITIVITY_OF_PER_NOTE_PITCH_BEND,
        value: ControlValue::new(12 << 25),
    });
    assert_eq!(len(&mut converter, range), 512);
    // Reset All Controllers returns each note's pressure, and says so once (RP-015).
    assert_eq!(pressures(&mut converter, change(121)), (513, 512));
    assert_eq!(len(&mut converter, change(123)), 513);
    let reset = m2(PerNoteManagement::Reset.voice(key(0)));
    // Each of the key's four notes still has its Volume, Pan, Tuning, Vibrato, Expression and
    // Brightness; its pressure is gone.
    assert_eq!(pressures(&mut converter, reset), (4 * 6, 0));
}
