use tutti_clap::{
    AudioPortFlags, AudioPortInfo, Direction, Inactive, NoteDialects, NotePortInfo, Plugin,
};
use tutti_plugin_types::{AudioPort, Error, EventPort, Ports, Role};

use crate::error_map;

/// The plugin's ports, per direction, in the order the plugin lists them.
///
/// A port the layer cannot read fails the call: an index is a position in its own list, so skipping one would move
/// every port after it.
pub(crate) fn ports(plugin: &mut Plugin<Inactive>) -> Result<Ports, Error> {
    Ok(Ports {
        audio_inputs: audio(plugin, Direction::Input)?,
        audio_outputs: audio(plugin, Direction::Output)?,
        event_inputs: events(plugin, Direction::Input)?,
        event_outputs: events(plugin, Direction::Output)?,
    })
}

/// Whether each note input port takes CLAP note events, in port order. A port that cannot be read takes none; the
/// ports were read before this, and a read that fails there refuses the activation.
pub(crate) fn takes_notes(plugin: &mut Plugin<Inactive>) -> Vec<bool> {
    let Some(view) = plugin.note_ports() else {
        return Vec::new();
    };
    view.ports(Direction::Input)
        .map(|port| port.is_ok_and(|port| port.supported_dialects.contains(NoteDialects::CLAP)))
        .collect()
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
                    Role::Main
                } else {
                    Role::Aux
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
