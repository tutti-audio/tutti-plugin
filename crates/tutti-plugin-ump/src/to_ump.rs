//! The way out: a plugin's event to packets.

use std::fmt;
use std::iter::FusedIterator;

use tutti_midi1::MidiChannel;
use tutti_midi1::channel_voice::NoteNumber;
use tutti_plugin_types::{Expression, OutEvent};
use tutti_ump::midi2::{ChannelVoice, Velocity};
use tutti_ump::reserved::MaybeReserved;
use tutti_ump::sysex7;
use tutti_ump::translation::IgnoredInMidi2Error;
use tutti_ump::{Address, Group, Message, Ump};
use tutti_units::RoundFrom;

use crate::expression;

/// Why an event cannot be turned into packets.
///
/// Printing it says which of these it was.
///
/// # Examples
///
/// MIDI has 16 channels, so an event on a 17th has no packet:
///
/// ```
/// use tutti_plugin_ump::tutti_midi1::channel_voice::NoteNumber;
/// use tutti_plugin_ump::tutti_plugin_types::OutEvent;
/// use tutti_plugin_ump::tutti_ump::Group;
/// use tutti_plugin_ump::tutti_units::Velocity;
/// use tutti_plugin_ump::{ToUmpError, to_ump};
///
/// let event = OutEvent::NoteOn {
///     port: 0,
///     channel: 16,
///     key: NoteNumber::new(60).unwrap(),
///     velocity: Velocity::CENTER,
///     id: None,
/// };
/// assert_eq!(to_ump(&event, Group::MIN).err(), Some(ToUmpError::Channel(16)));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ToUmpError {
    /// It is a control change that MIDI 2.0 only knows as part of a larger message: bank select,
    /// data entry, or the selection of an RPN or NRPN. A MIDI 2.0 receiver ignores it on its own
    /// (M2-104, 7.4.6).
    Controller(IgnoredInMidi2Error),
    /// Its channel is above 15.
    Channel(u16),
    /// The bytes of a SysEx message are no SysEx message: `0xF0`, then 7-bit bytes, then `0xF7`.
    SysEx(sysex7::Error),
    /// A note expression names no channel or no key, and a per-note message has to name both. A VST
    /// 3 plugin names the note's id alone: put in the channel and key of the note-on with that id
    /// first.
    NoNote,
    /// A note expression's value is past what the per-note message carries: a volume above 1, or a
    /// tuning that puts the note below key 0 or at or above 128 semitones.
    OutOfRange,
    /// This crate does not know the event.
    UnknownEvent,
}

impl fmt::Display for ToUmpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ToUmpError::Controller(_) => f.write_str("to_ump: the Control Change has no packet"),
            ToUmpError::Channel(channel) => {
                write!(f, "to_ump: a packet names no channel {channel}")
            }
            ToUmpError::SysEx(_) => f.write_str("to_ump: the bytes are no SysEx message"),
            ToUmpError::NoNote => f.write_str("to_ump: the note expression names no one note"),
            ToUmpError::OutOfRange => {
                f.write_str("to_ump: the note expression's value has no packet")
            }
            ToUmpError::UnknownEvent => f.write_str("to_ump: the event is of an unknown kind"),
        }
    }
}

impl std::error::Error for ToUmpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ToUmpError::Controller(error) => Some(error),
            ToUmpError::SysEx(error) => Some(error),
            ToUmpError::Channel(_)
            | ToUmpError::NoNote
            | ToUmpError::OutOfRange
            | ToUmpError::UnknownEvent => None,
        }
    }
}

/// The packets of one event, in order.
///
/// Every event is one packet but a SysEx message, which is as many SysEx7 packets as its bytes
/// take, six to each. You get this from [`to_ump`], which has an example.
#[derive(Debug, Clone)]
pub struct Packets<'a>(Inner<'a>);

#[derive(Debug, Clone)]
enum Inner<'a> {
    One(Option<Ump>),
    SysEx(sysex7::Packets<'a>),
}

impl Iterator for Packets<'_> {
    type Item = Ump;

    fn next(&mut self) -> Option<Ump> {
        match &mut self.0 {
            Inner::One(packet) => packet.take(),
            Inner::SysEx(packets) => packets.next(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.0 {
            Inner::One(packet) => {
                let left = usize::from(packet.is_some());
                (left, Some(left))
            }
            Inner::SysEx(packets) => packets.size_hint(),
        }
    }
}

impl ExactSizeIterator for Packets<'_> {}

impl FusedIterator for Packets<'_> {}

/// Turns an event from a plugin into MIDI 2.0 packets of `group`.
///
/// Use it to send what a plugin makes, such as the notes of an arpeggiator, to a MIDI output. It
/// does not allocate.
///
/// The event's port and note id are lost, since a message has no place for them.
///
/// # What each event becomes
///
/// MIDI 1.0 messages are translated to MIDI 2.0 (M2-104, D.3), and a SysEx message becomes SysEx7
/// packets (7.7). A note expression becomes the per-note message that
/// [`Converter`](crate::Converter) reads as that expression:
///
/// | Expression | MIDI 2.0 message |
/// |---|---|
/// | `Volume` | Registered Per-Note Controller 7, the square root of the amplitude, which is at most 1 |
/// | `Pan` | Registered Per-Note Controller 10 |
/// | `Tuning` | Registered Per-Note Controller 3, the pitch: the note's key plus the tuning (7.4.15.2) |
/// | `Vibrato` | Registered Per-Note Controller 77, Vibrato Depth |
/// | `Expression` | Registered Per-Note Controller 11 |
/// | `Brightness` | Registered Per-Note Controller 74 |
/// | `Pressure` | Poly Pressure |
///
/// # Errors
///
/// The event has no MIDI 2.0 message: see [`ToUmpError`].
///
/// # Examples
///
/// A SysEx message of seven bytes between `0xF0` and `0xF7` takes two packets:
///
/// ```
/// use tutti_plugin_ump::to_ump;
/// use tutti_plugin_ump::tutti_plugin_types::OutEvent;
/// use tutti_plugin_ump::tutti_ump::Group;
///
/// let data = [0xF0, 0x7D, 1, 2, 3, 4, 5, 6, 0xF7];
/// let event = OutEvent::SysEx { port: 0, data: &data };
/// assert_eq!(to_ump(&event, Group::MIN)?.count(), 2);
/// # Ok::<(), tutti_plugin_ump::ToUmpError>(())
/// ```
pub fn to_ump<'a>(event: &OutEvent<'a>, group: Group) -> Result<Packets<'a>, ToUmpError> {
    let (channel, voice) = match *event {
        OutEvent::NoteOn {
            channel,
            key,
            velocity,
            ..
        } => (
            channel,
            ChannelVoice::note_on(key, Velocity::round_from(velocity)),
        ),
        OutEvent::NoteOff {
            channel,
            key,
            velocity,
            ..
        } => (
            channel,
            ChannelVoice::note_off(key, Velocity::round_from(velocity)),
        ),
        OutEvent::Midi {
            channel, message, ..
        } => (
            channel,
            ChannelVoice::try_from(message).map_err(ToUmpError::Controller)?,
        ),
        OutEvent::NoteExpression {
            channel,
            key,
            expression,
            ..
        } => {
            let (Some(channel), Some(key)) = (channel, key) else {
                return Err(ToUmpError::NoNote);
            };
            (channel, per_note(key, expression)?)
        }
        OutEvent::SysEx { data, .. } => {
            let message = sysex7::Message::try_from(data).map_err(ToUmpError::SysEx)?;
            return Ok(Packets(Inner::SysEx(message.packets(group))));
        }
        _ => return Err(ToUmpError::UnknownEvent),
    };
    let channel = u8::try_from(channel)
        .ok()
        .and_then(MidiChannel::new)
        .ok_or(ToUmpError::Channel(channel))?;
    let packet = Ump::from(Message::midi2(Address { group, channel }, voice));
    Ok(Packets(Inner::One(Some(packet))))
}

/// The per-note message of an expression on the note `key`.
fn per_note(key: NoteNumber, value: Expression) -> Result<ChannelVoice, ToUmpError> {
    if let Expression::Pressure(pressure) = value {
        return Ok(ChannelVoice::PolyPressure {
            note: key,
            value: RoundFrom::round_from(pressure),
        });
    }
    let (controller, value) = expression::controller(key, value).ok_or(ToUmpError::OutOfRange)?;
    Ok(ChannelVoice::RegisteredPerNoteController {
        note: key,
        controller: MaybeReserved::Value(controller),
        value,
    })
}
