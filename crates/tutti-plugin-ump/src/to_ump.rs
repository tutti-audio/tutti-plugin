//! The way out: a plugin's event to a packet.

use std::fmt;

use tutti_midi1::MidiChannel;
use tutti_plugin_types::OutEvent;
use tutti_ump::midi2::{ChannelVoice, Velocity};
use tutti_ump::translation::IgnoredInMidi2Error;
use tutti_ump::{Address, Group, Message, Ump};
use tutti_units::RoundFrom;

/// Why a plugin's event is no packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ToUmpError {
    /// A Control Change a MIDI 2.0 receiver ignores (M2-104 section 7.4.6): Bank Select, Data Entry and the RPN and
    /// NRPN selects mean something only as a run, which one event is not.
    Controller(IgnoredInMidi2Error),
    /// The event's channel is past 15, the last a packet names.
    Channel(u16),
    /// A kind of event this crate does not know.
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

/// `event` as a MIDI 2.0 Protocol packet of `group`: a note with its 16-bit velocity, a MIDI 1.0 message as the MIDI
/// 2.0 one it means (M2-104 Appendix D.3). Every packet is Message Type 4, since a Group that sends it sends no MIDI
/// 1.0 channel voice packet (section 7.4). The event's port and note id are dropped.
///
/// # Errors
///
/// [`ToUmpError`], for an event that has no packet.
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
