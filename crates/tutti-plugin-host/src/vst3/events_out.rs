//! What a VST 3 plugin wrote in a block: its events, and its parameter changes, a queue of points per parameter.

use tutti_events::Timed;
use tutti_midi1::U7;
use tutti_midi1::channel_voice::Message;
use tutti_plugin_types::{OutEvent, OutNoteId, Output, ParamChange};
use tutti_units::{Losses, RoundFrom, Samples};
use tutti_vst3::{DataKind, Event, EventBody, OutChanges, OutEvents};

use crate::vst3::expression;
use crate::vst3::param_io::ProcessorParams;

/// Gives `output` what the plugin wrote: its events, and every point of the changes, merged into one list by offset.
pub(crate) fn take(
    events: &OutEvents,
    changes: &OutChanges,
    params: &ProcessorParams,
    output: &mut Output,
) {
    for timed in events {
        match event(&timed.value) {
            Some(event) => output.push_event(Timed::new(timed.offset, event)),
            None => output.add_lost(Losses::lost(1)),
        }
    }
    take_params(changes, params, output);
}

/// Gives `output` every point of the changes, in offset order: all a flush has, its points all at offset 0.
pub(crate) fn take_params(changes: &OutChanges, params: &ProcessorParams, output: &mut Output) {
    for (id, points) in changes {
        let declared = params.declares(id);
        for point in points {
            if declared {
                let change = ParamChange {
                    id,
                    value: point.value,
                };
                output.push_param(Timed::new(Samples::from(point.offset), change));
            } else {
                output.add_lost(Losses::lost(1));
            }
        }
    }
    output.sort_params();
}

/// The event as the layer says it; `None` for a kind it does not carry. Key pressure is the MIDI message, which has no
/// note id and 128 values. A note expression names its note by id alone.
fn event<'a>(event: &Event<'a>) -> Option<OutEvent<'a>> {
    let port = u16::try_from(event.bus).ok()?;
    Some(match event.body {
        EventBody::NoteOn(on) => OutEvent::NoteOn {
            port,
            channel: on.channel.get(),
            key: on.pitch,
            velocity: on.velocity,
            id: on.note_id.and_then(|id| OutNoteId::new(id.get())),
        },
        EventBody::NoteOff(off) => OutEvent::NoteOff {
            port,
            channel: off.channel.get(),
            key: off.pitch,
            velocity: off.velocity,
            id: off.note_id.and_then(|id| OutNoteId::new(id.get())),
        },
        EventBody::PolyPressure(pressure) => OutEvent::Midi {
            port,
            channel: pressure.channel.get(),
            message: Message::PolyphonicKeyPressure {
                note: pressure.pitch,
                pressure: U7::round_from(pressure.pressure),
            },
        },
        EventBody::LegacyMidiCcOut(midi) => OutEvent::Midi {
            port,
            channel: u16::from(midi.channel.get()),
            message: midi.message()?,
        },
        EventBody::Data {
            kind: DataKind::SysEx,
            bytes,
        } => OutEvent::SysEx { port, data: bytes },
        EventBody::NoteExpression(e) => OutEvent::NoteExpression {
            port,
            channel: None,
            key: None,
            id: e.note.and_then(|id| OutNoteId::new(id.get())),
            expression: expression::from_vst3(&e)?,
        },
        _ => return None,
    })
}
