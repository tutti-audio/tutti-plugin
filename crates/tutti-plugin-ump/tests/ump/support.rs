//! Packets to convert, and the events to expect.

use tutti_plugin_ump::Converter;
use tutti_plugin_ump::tutti_midi1::MidiChannel;
use tutti_plugin_ump::tutti_midi1::channel_voice::{Message as Midi1, NoteNumber};
use tutti_plugin_ump::tutti_midi1::control_change::ControllerNumber;
use tutti_plugin_ump::tutti_midi1::{U7, U14};
use tutti_plugin_ump::tutti_plugin_types::{Event, Expression, NoteId};
use tutti_plugin_ump::tutti_ump::function_block::GroupsSpanned;
use tutti_plugin_ump::tutti_ump::midi2::{BendValue, ChannelVoice, ControlValue, Velocity};
use tutti_plugin_ump::tutti_ump::reserved::MaybeReserved;
use tutti_plugin_ump::tutti_ump::{Address, Group, Message, Ump};
use tutti_plugin_ump::tutti_units::Semitones;

pub(crate) use tutti_plugin_ump::tutti_ump::midi2::RegisteredPerNoteController as Rpnc;

/// A converter of one Group with a per-note bend sensitivity of 48 semitones.
pub(crate) fn converter() -> Converter {
    Converter::new(GroupsSpanned::MIN, Semitones::new(48.0))
}

pub(crate) fn key(raw: u8) -> NoteNumber {
    NoteNumber::new(raw).expect("a key")
}

pub(crate) fn address(group: u8, channel: u8) -> Address {
    Address {
        group: Group::new(group).expect("a Group"),
        channel: MidiChannel::new(channel).expect("a channel"),
    }
}

/// A MIDI 2.0 packet of Group 0, channel 0.
pub(crate) fn m2(voice: ChannelVoice) -> Ump {
    Ump::from(Message::midi2(address(0, 0), voice))
}

/// A MIDI 1.0 packet of Group 0, channel 0.
pub(crate) fn m1(message: Midi1) -> Ump {
    Ump::from(Message::midi1(address(0, 0), message))
}

/// The events of `packet` on port 0.
pub(crate) fn convert(converter: &mut Converter, packet: Ump) -> Vec<Event<'_>> {
    converter.convert(0, packet).collect()
}

pub(crate) fn note_on(note: u8) -> Ump {
    m2(ChannelVoice::note_on(key(note), Velocity::MAX))
}

pub(crate) fn note_off(note: u8) -> Ump {
    m2(ChannelVoice::note_off(key(note), Velocity::MIN))
}

/// Starts a note on `note` and returns its id.
pub(crate) fn start(converter: &mut Converter, note: u8) -> NoteId {
    match converter.convert(0, note_on(note)).next() {
        Some(Event::NoteOn { id: Some(id), .. }) => id,
        other => panic!("not a note on with an id: {other:?}"),
    }
}

/// Releases a note of `note` and returns the id its `NoteOff` names.
pub(crate) fn stop(converter: &mut Converter, note: u8) -> Option<NoteId> {
    match convert(converter, note_off(note))[..] {
        [Event::NoteOff { id, .. }] => id,
        ref other => panic!("not one note off: {other:?}"),
    }
}

pub(crate) fn registered(note: u8, controller: Rpnc, value: u32) -> Ump {
    m2(ChannelVoice::RegisteredPerNoteController {
        note: key(note),
        controller: MaybeReserved::Value(controller),
        value: ControlValue::new(value),
    })
}

pub(crate) fn bend(note: u8, value: BendValue) -> Ump {
    m2(ChannelVoice::PerNotePitchBend {
        note: key(note),
        value,
    })
}

pub(crate) fn pressure(note: u8, value: u32) -> Ump {
    m2(ChannelVoice::PolyPressure {
        note: key(note),
        value: ControlValue::new(value),
    })
}

/// The expression event of note `id` of `note` on port 0, channel 0.
pub(crate) fn expression(note: u8, id: NoteId, expression: Expression) -> Event<'static> {
    Event::NoteExpression {
        port: 0,
        channel: 0,
        key: key(note),
        id: Some(id),
        expression,
    }
}

pub(crate) fn tuning(note: u8, id: NoteId, semitones: f64) -> Event<'static> {
    expression(note, id, Expression::Tuning(Semitones::new(semitones)))
}

/// A Control Change as the plugin is given it, on port 0, channel 0.
pub(crate) fn cc(controller: u8, value: u8) -> Event<'static> {
    midi(Midi1::ControlChange {
        controller: ControllerNumber::new(controller).expect("a controller"),
        value: seven(value),
    })
}

pub(crate) fn midi(message: Midi1) -> Event<'static> {
    Event::Midi {
        port: 0,
        channel: 0,
        message,
    }
}

pub(crate) fn seven(value: u8) -> U7 {
    U7::new(value).expect("a data byte")
}

pub(crate) fn fourteen(value: u16) -> U14 {
    U14::new(value).expect("14 bits")
}
