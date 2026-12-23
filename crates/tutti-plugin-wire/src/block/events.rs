//! The records of the events an app pushes and of those a plugin writes.

use tutti_events::Timed;
use tutti_midi1::channel_voice::{Message, NoteNumber};
use tutti_midi1::data_format::parse_exact;
use tutti_midi1::{Message as Midi1, MidiChannel};
use tutti_plugin_types::{Event, Expression, NoteId, OutEvent, OutNoteId};
use tutti_units::{Amplitude, Normalized, Pan, Samples, Semitones, Velocity};

use super::bytes::{Get, Put, flag};

const NOTE_ON: u8 = 0;
const NOTE_OFF: u8 = 1;
const CHOKE: u8 = 2;
const EXPRESSION: u8 = 3;
const MIDI: u8 = 4;
const SYSEX: u8 = 5;

/// A note id as CLAP and VST 3 write one: -1 is none.
const NO_ID: i32 = -1;

fn put_note(put: &mut Put<'_>, tag: u8, port: u16, channel: u16, key: NoteNumber) {
    put.u8(tag);
    put.u16(port);
    put.u16(channel);
    put.u8(key.get());
}

fn get_key(get: &mut Get<'_>) -> Option<NoteNumber> {
    NoteNumber::new(get.u8()?)
}

fn get_id(get: &mut Get<'_>) -> Option<Option<NoteId>> {
    match get.i32()? {
        NO_ID => Some(None),
        id => NoteId::new(id).map(Some),
    }
}

fn get_out_id(get: &mut Get<'_>) -> Option<Option<OutNoteId>> {
    match get.i32()? {
        NO_ID => Some(None),
        id => OutNoteId::new(id).map(Some),
    }
}

/// Which parts of an outgoing note expression's note are named.
const CHANNEL: u8 = 1;
const KEY: u8 = 2;

fn put_expression(put: &mut Put<'_>, expression: Expression) {
    let (kind, value) = match expression {
        Expression::Volume(v) => (0, v.get()),
        Expression::Pan(v) => (1, v.get()),
        Expression::Tuning(v) => (2, v.get()),
        Expression::Vibrato(v) => (3, v.get()),
        Expression::Expression(v) => (4, v.get()),
        Expression::Brightness(v) => (5, v.get()),
        Expression::Pressure(v) => (6, v.get()),
    };
    put.u8(kind);
    put.f64(value);
}

fn put_midi(put: &mut Put<'_>, port: u16, channel: u16, message: Message) {
    put.u8(MIDI);
    put.u16(port);
    put.u16(channel);
    // The channel travels beside the bytes, as an event has it.
    let bytes = MidiChannel::new(0).map(|zero| message.to_bytes(zero));
    let bytes = bytes.as_ref().map_or(&[][..], |bytes| bytes.as_slice());
    put.u8(u8::try_from(bytes.len()).unwrap_or(0));
    put.bytes(bytes);
}

fn get_midi(get: &mut Get<'_>) -> Option<(u16, u16, Message)> {
    let (port, channel) = (get.u16()?, get.u16()?);
    let len = usize::from(get.u8()?);
    match parse_exact(get.bytes(len)?)? {
        Midi1::ChannelVoice(_, message) => Some((port, channel, message)),
        _ => None,
    }
}

/// Writes `event` at `offset`; false for a kind this protocol does not know.
pub fn put_event(put: &mut Put<'_>, offset: u32, event: &Event<'_>) -> bool {
    put.u32(offset);
    match *event {
        Event::NoteOn {
            port,
            channel,
            key,
            velocity,
            id,
        } => {
            put_note(put, NOTE_ON, port, channel, key);
            put.f64(velocity.get());
            put.i32(id.map_or(NO_ID, NoteId::get));
        }
        Event::NoteOff {
            port,
            channel,
            key,
            velocity,
            id,
        } => {
            put_note(put, NOTE_OFF, port, channel, key);
            put.f64(velocity.get());
            put.i32(id.map_or(NO_ID, NoteId::get));
        }
        Event::NoteChoke {
            port,
            channel,
            key,
            id,
        } => {
            put_note(put, CHOKE, port, channel, key);
            put.i32(id.map_or(NO_ID, NoteId::get));
        }
        Event::NoteExpression {
            port,
            channel,
            key,
            id,
            expression,
        } => {
            put_note(put, EXPRESSION, port, channel, key);
            put.i32(id.map_or(NO_ID, NoteId::get));
            put_expression(put, expression);
        }
        Event::Midi {
            port,
            channel,
            message,
        } => put_midi(put, port, channel, message),
        Event::SysEx { port, data } => {
            put.u8(SYSEX);
            put.u16(port);
            put.count(data.len());
            put.bytes(data);
        }
        _ => return false,
    }
    true
}

fn get_expression(get: &mut Get<'_>) -> Option<Expression> {
    let (kind, value) = (get.u8()?, get.f64()?);
    Some(match kind {
        0 => Expression::Volume(Amplitude::new(value)?),
        1 => Expression::Pan(Pan::new(value)?),
        2 => Expression::Tuning(Semitones::new(value)),
        3 => Expression::Vibrato(Normalized::new(value)?),
        4 => Expression::Expression(Normalized::new(value)?),
        5 => Expression::Brightness(Normalized::new(value)?),
        6 => Expression::Pressure(Normalized::new(value)?),
        _ => return None,
    })
}

/// Reads an event and its offset.
pub fn get_event<'a>(get: &mut Get<'a>) -> Option<Timed<Event<'a>>> {
    let offset = Samples::new(get.count()?);
    let event = match get.u8()? {
        tag @ (NOTE_ON | NOTE_OFF) => {
            let (port, channel, key) = (get.u16()?, get.u16()?, get_key(get)?);
            let velocity = Velocity::new(get.f64()?)?;
            let id = get_id(get)?;
            if tag == NOTE_ON {
                Event::NoteOn {
                    port,
                    channel,
                    key,
                    velocity,
                    id,
                }
            } else {
                Event::NoteOff {
                    port,
                    channel,
                    key,
                    velocity,
                    id,
                }
            }
        }
        CHOKE => Event::NoteChoke {
            port: get.u16()?,
            channel: get.u16()?,
            key: get_key(get)?,
            id: get_id(get)?,
        },
        EXPRESSION => Event::NoteExpression {
            port: get.u16()?,
            channel: get.u16()?,
            key: get_key(get)?,
            id: get_id(get)?,
            expression: get_expression(get)?,
        },
        MIDI => {
            let (port, channel, message) = get_midi(get)?;
            Event::Midi {
                port,
                channel,
                message,
            }
        }
        SYSEX => {
            let port = get.u16()?;
            let len = get.count()?;
            Event::SysEx {
                port,
                data: get.bytes(len)?,
            }
        }
        _ => return None,
    };
    Some(Timed::new(offset, event))
}

pub(super) fn put_out_event(put: &mut Put<'_>, offset: Samples, event: &OutEvent<'_>) {
    put.count(offset.get());
    match *event {
        OutEvent::NoteOn {
            port,
            channel,
            key,
            velocity,
            id,
        } => {
            put_note(put, NOTE_ON, port, channel, key);
            put.f64(velocity.get());
            put.i32(id.map_or(NO_ID, OutNoteId::get));
        }
        OutEvent::NoteOff {
            port,
            channel,
            key,
            velocity,
            id,
        } => {
            put_note(put, NOTE_OFF, port, channel, key);
            put.f64(velocity.get());
            put.i32(id.map_or(NO_ID, OutNoteId::get));
        }
        OutEvent::Midi {
            port,
            channel,
            message,
        } => put_midi(put, port, channel, message),
        OutEvent::NoteExpression {
            port,
            channel,
            key,
            id,
            expression,
        } => {
            put.u8(EXPRESSION);
            put.u16(port);
            put.u8(flag(channel.is_some(), CHANNEL) | flag(key.is_some(), KEY));
            put.u16(channel.unwrap_or(0));
            put.u8(key.map_or(0, NoteNumber::get));
            put.i32(id.map_or(NO_ID, OutNoteId::get));
            put_expression(put, expression);
        }
        OutEvent::SysEx { port, data } => {
            put.u8(SYSEX);
            put.u16(port);
            put.count(data.len());
            put.bytes(data);
        }
        // A kind this protocol does not know: the server is built with the types it sends.
        _ => put.u8(u8::MAX),
    }
}

/// Reads an event a plugin wrote and its offset.
pub fn get_out_event<'a>(get: &mut Get<'a>) -> Option<Timed<OutEvent<'a>>> {
    let offset = Samples::new(get.count()?);
    let event = match get.u8()? {
        tag @ (NOTE_ON | NOTE_OFF) => {
            let (port, channel, key) = (get.u16()?, get.u16()?, get_key(get)?);
            let velocity = Velocity::new(get.f64()?)?;
            let id = get_out_id(get)?;
            if tag == NOTE_ON {
                OutEvent::NoteOn {
                    port,
                    channel,
                    key,
                    velocity,
                    id,
                }
            } else {
                OutEvent::NoteOff {
                    port,
                    channel,
                    key,
                    velocity,
                    id,
                }
            }
        }
        MIDI => {
            let (port, channel, message) = get_midi(get)?;
            OutEvent::Midi {
                port,
                channel,
                message,
            }
        }
        EXPRESSION => {
            let port = get.u16()?;
            let named = get.u8()?;
            let (channel, key) = (get.u16()?, get.u8()?);
            let key = match named & KEY {
                0 => None,
                _ => Some(NoteNumber::new(key)?),
            };
            OutEvent::NoteExpression {
                port,
                channel: (named & CHANNEL != 0).then_some(channel),
                key,
                id: get_out_id(get)?,
                expression: get_expression(get)?,
            }
        }
        SYSEX => {
            let port = get.u16()?;
            let len = get.count()?;
            OutEvent::SysEx {
                port,
                data: get.bytes(len)?,
            }
        }
        _ => return None,
    };
    Some(Timed::new(offset, event))
}
