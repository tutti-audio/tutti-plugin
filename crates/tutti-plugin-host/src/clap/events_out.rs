//! What a CLAP plugin wrote in a block, read from its one list of events and parameter values.

use tutti_clap::{EventBody, NoteAddress, NoteExpression, OutEvents};
use tutti_events::Timed;
use tutti_midi1::{Message, U7, channel_voice};
use tutti_plugin_types::{NoteId, OutEvent, OutNoteId, Output};
use tutti_units::{Losses, RoundFrom, Velocity};

use crate::clap::expression;
use crate::clap::param_io::ProcessorParams;
use crate::note_table::NoteTable;

/// Gives `output` what the plugin wrote, records its edits, and takes the notes it ended out of `table`.
pub(crate) fn take(
    out: &OutEvents,
    params: &mut ProcessorParams,
    table: &mut NoteTable,
    output: &mut Output,
) {
    for timed in out {
        if edit(timed.value.body, params, output) {
            continue;
        }
        match timed.value.body {
            EventBody::NoteOn(on) => {
                let Ok(port) = u16::try_from(on.address.port_index.get()) else {
                    output.add_lost(Losses::lost(1));
                    continue;
                };
                let event = OutEvent::NoteOn {
                    port,
                    channel: u16::from(on.address.channel.get()),
                    key: on.address.key,
                    velocity: on.velocity,
                    id: on.address.note_id.and_then(|id| OutNoteId::new(id.get())),
                };
                output.push_event(Timed::new(timed.offset, event));
            }
            EventBody::NoteOff(off) => match note_off(off.address, off.velocity) {
                Some(event) => output.push_event(Timed::new(timed.offset, event)),
                None => output.add_lost(Losses::lost(1)),
            },
            EventBody::Midi(midi) => match (midi.message(), u16::try_from(midi.port_index.get())) {
                (Some(Message::ChannelVoice(channel, message)), Ok(port)) => {
                    let event = midi_event(port, u16::from(channel.get()), message);
                    output.push_event(Timed::new(timed.offset, event));
                }
                _ => output.add_lost(Losses::lost(1)),
            },
            EventBody::MidiSysex(sysex) => match u16::try_from(sysex.port_index.get()) {
                Ok(port) => {
                    let data = sysex.buffer;
                    output.push_event(Timed::new(timed.offset, OutEvent::SysEx { port, data }));
                }
                Err(_) => output.add_lost(Losses::lost(1)),
            },
            EventBody::NoteExpression(e) => match note_expression(e) {
                Some(event) => output.push_event(Timed::new(timed.offset, event)),
                None => output.add_lost(Losses::lost(1)),
            },
            // The layer's own, not the app's: the note is gone.
            EventBody::NoteEnd(address) => table.end(
                address
                    .port_index
                    .and_then(|port| u16::try_from(port.get()).ok()),
                address.channel.map(|channel| u16::from(channel.get())),
                address.key,
                address.note_id.and_then(|id| NoteId::new(id.get())),
            ),
            EventBody::ParamValue(value) => match params.change(&value) {
                Some(change) => output.push_param(Timed::new(timed.offset, change)),
                None => output.add_lost(Losses::lost(1)),
            },
            _ => output.add_lost(Losses::lost(1)),
        }
    }
}

/// Records the edits of a block the plugin failed, whose other output is meaningless: an end of a gesture is not lost
/// with the block.
pub(crate) fn take_edits(out: &OutEvents, params: &mut ProcessorParams, output: &mut Output) {
    for timed in out {
        edit(timed.value.body, params, output);
    }
}

/// Whether `body` is an edit, which is then recorded: a gesture's start or end, or a value inside one. A gesture event
/// of a parameter the plugin did not declare, a start with a gesture open and an end with none are counted as lost.
fn edit(body: EventBody<'_>, params: &mut ProcessorParams, output: &mut Output) -> bool {
    let (id, begins) = match body {
        EventBody::ParamGestureBegin(id) => (id, true),
        EventBody::ParamGestureEnd(id) => (id, false),
        EventBody::ParamValue(value) => {
            let Some(slot) = params.slot(value.param_id) else {
                return false;
            };
            // A value for one note, or outside the range, is no edit of the parameter.
            match params.change(&value) {
                Some(change) if params.edits.open(slot) => {
                    params.edits.value(slot, change.value);
                    return true;
                }
                _ => return false,
            }
        }
        _ => return false,
    };
    let recorded = params.slot(id).is_some_and(|slot| {
        if begins {
            params.edits.begin(slot)
        } else {
            params.edits.end(slot)
        }
    });
    if !recorded {
        output.add_lost(Losses::lost(1));
    }
    true
}

/// A note expression on a port; a `-1` for the channel, key or id is kept as none, the wildcard it is.
fn note_expression(event: NoteExpression) -> Option<OutEvent<'static>> {
    let address = event.address;
    Some(OutEvent::NoteExpression {
        port: u16::try_from(address.port_index?.get()).ok()?,
        channel: address.channel.map(|channel| u16::from(channel.get())),
        key: address.key,
        id: address.note_id.and_then(|id| OutNoteId::new(id.get())),
        expression: expression::from_clap(event.expression)?,
    })
}

/// The release velocity of a Note On of velocity 0, which says none (MIDI 1.0, "Note Off").
const NO_RELEASE_VELOCITY: U7 = U7::new(64).unwrap();

/// A MIDI message as an event: a note is one like any other, however the plugin writes it.
fn midi_event(port: u16, channel: u16, message: channel_voice::Message) -> OutEvent<'static> {
    match message {
        channel_voice::Message::NoteOn { note, velocity } if velocity != U7::MIN => {
            OutEvent::NoteOn {
                port,
                channel,
                key: note,
                velocity: Velocity::round_from(velocity),
                id: None,
            }
        }
        // A Note On of velocity 0 is a Note Off.
        channel_voice::Message::NoteOn { note, .. } => OutEvent::NoteOff {
            port,
            channel,
            key: note,
            velocity: Velocity::round_from(NO_RELEASE_VELOCITY),
            id: None,
        },
        channel_voice::Message::NoteOff { note, velocity } => OutEvent::NoteOff {
            port,
            channel,
            key: note,
            velocity: Velocity::round_from(velocity),
            id: None,
        },
        message => OutEvent::Midi {
            port,
            channel,
            message,
        },
    }
}

/// A note-off that names its port, channel and key; CLAP's `-1` in one of them names no single note.
fn note_off(address: NoteAddress, velocity: Velocity) -> Option<OutEvent<'static>> {
    Some(OutEvent::NoteOff {
        port: u16::try_from(address.port_index?.get()).ok()?,
        channel: u16::from(address.channel?.get()),
        key: address.key?,
        velocity,
        id: address.note_id.and_then(|id| OutNoteId::new(id.get())),
    })
}

#[cfg(test)]
mod tests {
    use tutti_midi1::channel_voice::NoteNumber;

    use super::*;

    #[test]
    fn a_note_written_as_midi_is_a_note() {
        let key = NoteNumber::new(60).unwrap();
        let velocity = U7::MAX;
        let off = |velocity: U7| OutEvent::NoteOff {
            port: 1,
            channel: 2,
            key,
            velocity: Velocity::round_from(velocity),
            id: None,
        };
        let on = channel_voice::Message::NoteOn {
            note: key,
            velocity,
        };
        assert_eq!(
            midi_event(1, 2, on),
            OutEvent::NoteOn {
                port: 1,
                channel: 2,
                key,
                velocity: Velocity::MAX,
                id: None,
            }
        );
        let message = channel_voice::Message::NoteOff {
            note: key,
            velocity,
        };
        assert_eq!(midi_event(1, 2, message), off(U7::MAX));
        let message = channel_voice::Message::NoteOn {
            note: key,
            velocity: U7::MIN,
        };
        assert_eq!(midi_event(1, 2, message), off(U7::new(64).unwrap()));

        let message = channel_voice::Message::ProgramChange(velocity);
        let same = OutEvent::Midi {
            port: 1,
            channel: 2,
            message,
        };
        assert_eq!(midi_event(1, 2, message), same);
    }
}
