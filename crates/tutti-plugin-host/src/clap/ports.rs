use tutti_clap::{
    AudioPortFlags, AudioPortInfo, Direction, Inactive, NoteDialects, NotePortInfo, Plugin,
};
use tutti_plugin_types::{AudioPort, Error, EventPort, MidiAccepts, PortAccepts, PortRole, Ports};

use crate::clap::error_map;
use crate::input::NotePort;

/// The plugin's ports, per direction, in the order the plugin lists them.
///
/// A port the layer cannot read fails the call: an index is a position in its own list, so skipping
/// one would move every port after it.
pub(crate) fn ports(plugin: &mut Plugin<Inactive>) -> Result<Ports, Error> {
    Ok(Ports {
        audio_inputs: audio(plugin, Direction::Input)?,
        audio_outputs: audio(plugin, Direction::Output)?,
        event_inputs: events(plugin, Direction::Input)?,
        event_outputs: events(plugin, Direction::Output)?,
    })
}

/// What each note input port takes, in port order, `ports` being the ports as [`ports`] read them.
/// A port that cannot be read takes nothing; the ports were read before this, and a read that fails
/// there refuses the activation.
pub(crate) fn note_ports(plugin: &mut Plugin<Inactive>, ports: &[EventPort]) -> Box<[NotePort]> {
    let dialects: Vec<NoteDialects> = match plugin.note_ports() {
        None => Vec::new(),
        Some(view) => view
            .ports(Direction::Input)
            .map(|port| port.map_or(NoteDialects::empty(), |port| port.supported_dialects))
            .collect(),
    };
    ports
        .iter()
        .zip(dialects)
        .map(|(port, dialects)| note_port(port.channels.count(), dialects))
        .collect()
}

/// What a port of `channels` channels takes that supports `dialects` (`ext/note-ports.h`). CLAP's
/// note events and note expressions are the CLAP dialect's; MIDI and SysEx events are the MIDI
/// dialects'. MIDI 2.0 is not sent.
fn note_port(channels: usize, dialects: NoteDialects) -> NotePort {
    let clap = dialects.contains(NoteDialects::CLAP);
    let midi = dialects.intersects(NoteDialects::MIDI | NoteDialects::MIDI_MPE);
    NotePort {
        accepts: PortAccepts {
            channels,
            notes: clap || midi,
            chokes: clap,
            expressions: clap,
            pressure: clap,
            midi: if midi {
                MidiAccepts::All
            } else {
                MidiAccepts::Nothing
            },
            sysex: midi,
        },
        notes_as_midi: midi && !clap,
        map: None,
    }
}

fn audio(plugin: &mut Plugin<Inactive>, direction: Direction) -> Result<Vec<AudioPort>, Error> {
    let infos = match plugin.audio_ports() {
        None => Vec::new(),
        Some(view) => view
            .ports(direction)
            .enumerate()
            .map(|(index, port)| {
                port.map_err(|e| {
                    error_map::clap(
                        format!("ports: audio {direction} port {index} could not be read"),
                        e,
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?,
    };
    infos
        .iter()
        .enumerate()
        .map(|(index, info)| {
            Ok(AudioPort {
                name: info.name.clone(),
                role: if info.flags.contains(AudioPortFlags::IS_MAIN) {
                    PortRole::Main
                } else {
                    PortRole::Aux
                },
                channels: plugin
                    .port_channel_map(direction, u32::try_from(index).unwrap_or(u32::MAX))
                    .map_err(|e| {
                        error_map::clap(
                            format!(
                                "ports: audio {direction} port {index}'s channels could not be read"
                            ),
                            e,
                        )
                    })?,
                // CLAP has no flag for it: a port is active until the host switches it.
                default_active: AudioPortInfo::DEFAULT_ACTIVE,
            })
        })
        .collect()
}

fn events(plugin: &mut Plugin<Inactive>, direction: Direction) -> Result<Vec<EventPort>, Error> {
    let Some(view) = plugin.note_ports() else {
        return Ok(Vec::new());
    };
    view.ports(direction)
        .enumerate()
        .map(|(index, port)| {
            let port = port.map_err(|e| {
                error_map::clap(
                    format!("ports: event {direction} port {index} could not be read"),
                    e,
                )
            })?;
            Ok(EventPort {
                name: port.name,
                channels: NotePortInfo::CHANNELS,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A port that supports neither the CLAP nor a MIDI dialect (MIDI 2.0 alone) takes nothing, and
    /// one that supports no MIDI dialect takes no MIDI and no SysEx.
    #[test]
    fn a_port_takes_what_its_dialects_say() {
        let port = |dialects| note_port(16, dialects);
        let none = port(NoteDialects::MIDI2);
        assert_eq!(
            none.accepts,
            PortAccepts {
                channels: 16,
                ..PortAccepts::default()
            }
        );
        let clap = port(NoteDialects::CLAP).accepts;
        assert!(clap.notes && clap.chokes && clap.expressions && clap.pressure && !clap.sysex);
        assert_eq!(clap.midi, MidiAccepts::Nothing);
        for dialects in [NoteDialects::MIDI, NoteDialects::MIDI_MPE] {
            let midi = port(dialects);
            assert!(midi.notes_as_midi && midi.accepts.notes);
            assert_eq!(
                (midi.accepts.midi, midi.accepts.sysex),
                (MidiAccepts::All, true)
            );
            assert!(!midi.accepts.chokes && !midi.accepts.expressions && !midi.accepts.pressure);
        }
    }
}
