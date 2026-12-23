//! The way out: a plugin's event to a packet.

use std::fmt;

use tutti_midi1::MidiChannel;
use tutti_plugin_types::OutEvent;
use tutti_ump::midi2::{ChannelVoice, Velocity};
use tutti_ump::translation::IgnoredInMidi2Error;
use tutti_ump::{Address, Group, Message, Ump};
use tutti_units::RoundFrom;

/// Why an event cannot be turned into a MIDI 2.0 message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ToUmpError {
    /// It is a control change that MIDI 2.0 only knows as part of a larger message: bank select, data entry, or the
    /// selection of an RPN or NRPN. A MIDI 2.0 receiver ignores it on its own (M2-104, 7.4.6).
    Controller(IgnoredInMidi2Error),
    /// Its channel is above 15.
    Channel(u16),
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
            ToUmpError::UnknownEvent => f.write_str("to_ump: the event is of an unknown kind"),
        }
    }
}

impl std::error::Error for ToUmpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ToUmpError::Controller(error) => Some(error),
            ToUmpError::Channel(_) | ToUmpError::UnknownEvent => None,
        }
    }
}

/// Turns an event from a plugin into a MIDI 2.0 message of `group`.
///
/// The event's port and note id are lost, since a message has no place for them. MIDI 1.0 messages are translated to
/// MIDI 2.0 (M2-104, D.3).
///
/// # Errors
///
/// The event has no MIDI 2.0 message: see [`ToUmpError`].
pub fn to_ump(event: &OutEvent, group: Group) -> Result<Ump, ToUmpError> {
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
        _ => return Err(ToUmpError::UnknownEvent),
    };
    let channel = u8::try_from(channel)
        .ok()
        .and_then(MidiChannel::new)
        .ok_or(ToUmpError::Channel(channel))?;
    Ok(Ump::from(Message::midi2(Address { group, channel }, voice)))
}
