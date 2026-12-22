//! What a CLAP plugin wrote in a block, read from its one list of events and parameter values.

use tutti_clap::{EventBody, NoteAddress, OutEvents};
use tutti_midi1::Message;
use tutti_plugin_types::{NoteId, OutEvent, OutNoteId};

use crate::clap::param_io::ParamIn;
use crate::note_table::NoteTable;
use crate::process::Output;

/// Gives `output` what the plugin wrote, and takes the notes it ended out of `table`.
pub(crate) fn take(out: &OutEvents, params: &ParamIn, table: &mut NoteTable, output: &mut Output) {
    for timed in out {
        match timed.value.body {
            EventBody::NoteOn(on) => {
                let Ok(port) = u16::try_from(on.address.port_index.get()) else {
                    output.lose();
                    continue;
                };
                let event = OutEvent::NoteOn {
                    port,
                    channel: u16::from(on.address.channel.get()),
                    key: on.address.key,
                    velocity: on.velocity,
                    id: on.address.note_id.and_then(|id| OutNoteId::new(id.get())),
                };
                output.push_event(timed.offset, event);
            }
            EventBody::NoteOff(off) => match note_off(off.address, off.velocity) {
                Some(event) => output.push_event(timed.offset, event),
                None => output.lose(),
            },
            EventBody::Midi(midi) => match (midi.message(), u16::try_from(midi.port_index.get())) {
                (Some(Message::ChannelVoice(channel, message)), Ok(port)) => {
                    let event = OutEvent::Midi {
                        port,
                        channel: u16::from(channel.get()),
                        message,
                    };
                    output.push_event(timed.offset, event);
                }
                _ => output.lose(),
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
                Some(change) => output.push_param(timed.offset, change),
                None => output.lose(),
            },
            _ => output.lose(),
        }
    }
}

/// A note-off that names its port, channel and key; CLAP's `-1` in one of them names no single note.
fn note_off(address: NoteAddress, velocity: tutti_units::Velocity) -> Option<OutEvent> {
    Some(OutEvent::NoteOff {
        port: u16::try_from(address.port_index?.get()).ok()?,
        channel: u16::from(address.channel?.get()),
        key: address.key?,
        velocity,
        id: address.note_id.and_then(|id| OutNoteId::new(id.get())),
    })
}
