use tutti_buffers::{AmbisonicOrder, ChannelCount, ChannelMap, MAX_CHANNELS};
use tutti_clap::{AudioPortFlags, AudioPortInfo, Direction, Inactive, Plugin, PortType};
use tutti_plugin_types::{AudioPort, Error, EventPort, Ports, Role};

use crate::convert::channel_count;
use crate::error_map;

/// The channels of a CLAP note port: 16, the MIDI channels.
const NOTE_CHANNELS: u16 = 16;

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
                channels: channels(plugin, direction, index, info)?,
                // CLAP has no flag for it: a port is active until the host switches it.
                default_active: true,
            })
        })
        .collect()
}

/// What a port carries: the type CLAP names and, for surround and ambisonic, the extension that says which.
///
/// A port with no type, a type of another extension, or a layout no `ChannelMap` holds is `Discrete` with the
/// channel count the plugin declared.
fn channels(
    plugin: &mut Plugin<Inactive>,
    direction: Direction,
    index: usize,
    info: &AudioPortInfo,
) -> Result<ChannelMap, Error> {
    let what = format!("audio {direction} port {index}");
    let count = channel_count("ports", &what, info.channel_count)?;
    let at = u32::try_from(index).unwrap_or(u32::MAX);
    Ok(match &info.port_type {
        Some(PortType::Mono) if count == ChannelCount::MONO => ChannelMap::MONO,
        Some(PortType::Stereo) if count == ChannelCount::STEREO => ChannelMap::STEREO,
        Some(PortType::Surround) if count.count() <= MAX_CHANNELS => match plugin.surround() {
            None => ChannelMap::Discrete(count),
            Some(view) => {
                let mut map = [0u8; MAX_CHANNELS];
                let stored = view.channel_map(direction, at, &mut map).map_err(|e| {
                    error_map::clap(format!("ports: {what}'s channel map could not be read"), e)
                })?;
                tutti_clap::speaker_arrangement(&map[..stored])
                    .map_or(ChannelMap::Discrete(count), ChannelMap::Speakers)
            }
        },
        Some(PortType::Ambisonic) => ambisonic(plugin, direction, at, count),
        _ => ChannelMap::Discrete(count),
    })
}

/// An ambisonic port: the plugin's ordering and scaling at the order its channel count says, or `Discrete` where
/// there is none (no extension, a count that is no `(order + 1)^2`, or Furse-Malham above third order).
fn ambisonic(
    plugin: &mut Plugin<Inactive>,
    direction: Direction,
    index: u32,
    count: ChannelCount,
) -> ChannelMap {
    let order = order_of(count);
    plugin
        .ambisonic()
        .and_then(|view| view.config(direction, index))
        .zip(order)
        .and_then(|(config, order)| config.format(order))
        .map_or(ChannelMap::Discrete(count), ChannelMap::Ambisonic)
}

/// The order whose `(order + 1)^2` channels `count` is, up to the seventh.
fn order_of(count: ChannelCount) -> Option<AmbisonicOrder> {
    (0..=7u8)
        .find(|n| usize::from(*n + 1).pow(2) == count.count())
        .and_then(AmbisonicOrder::new)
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
                channels: ChannelCount::from(NOTE_CHANNELS),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ambisonic_port_has_the_order_its_channel_count_squares_to() {
        for (count, order) in [
            (1, 0),
            (4, 1),
            (9, 2),
            (16, 3),
            (25, 4),
            (36, 5),
            (49, 6),
            (64, 7),
        ] {
            let found = order_of(ChannelCount::from(count)).map(|o| o.channels().count());
            assert_eq!(found, Some(usize::from(count)), "order {order}");
        }
        for count in [0, 2, 3, 5, 8, 15, 63, 65, 81] {
            assert_eq!(order_of(ChannelCount::from(count)), None, "{count}");
        }
    }
}
