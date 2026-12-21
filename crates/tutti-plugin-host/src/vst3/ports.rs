use tutti_buffers::ChannelMap;
use tutti_plugin_types::{AudioPort, Error, ErrorKind, EventPort, Ports, Role};
use tutti_vst3::{BusFlags, BusInfo, BusType, Direction, Inactive, MediaType, Plugin};

use super::speakers;
use crate::convert::channel_count;
use crate::error_map;

/// The plugin's buses, per media type and direction, in the order the plugin lists them.
///
/// A bus the layer cannot read fails the call: an index is a position in its own list, so skipping one would move every
/// bus after it.
pub(crate) fn ports(plugin: &mut Plugin<Inactive>) -> Result<Ports, Error> {
    Ok(Ports {
        audio_inputs: audio(plugin, Direction::Input)?,
        audio_outputs: audio(plugin, Direction::Output)?,
        event_inputs: events(plugin, Direction::Input)?,
        event_outputs: events(plugin, Direction::Output)?,
    })
}

fn name(direction: Direction) -> &'static str {
    match direction {
        Direction::Input => "input",
        _ => "output",
    }
}

/// The buses of `media` and `direction`, each read with its index.
fn buses(
    plugin: &Plugin<Inactive>,
    media: MediaType,
    direction: Direction,
) -> Result<Vec<BusInfo>, Error> {
    let kind = if media == MediaType::Audio {
        "audio"
    } else {
        "event"
    };
    let call = format!("ports: {kind} {} bus", name(direction));
    plugin
        .buses(media, direction)
        .map_err(|e| error_map::vst3(format!("{call}es could not be counted"), e))?
        .enumerate()
        .map(|(index, bus)| {
            bus.map_err(|e| error_map::vst3(format!("{call} {index} could not be read"), e))
        })
        .collect()
}

fn audio(plugin: &mut Plugin<Inactive>, direction: Direction) -> Result<Vec<AudioPort>, Error> {
    let infos = buses(plugin, MediaType::Audio, direction)?;
    infos
        .into_iter()
        .enumerate()
        .map(|(index, info)| {
            let what = format!("audio {} bus {index}", name(direction));
            let mask = plugin.bus_arrangement(direction, index).map_err(|e| {
                error_map::vst3(format!("ports: {what}'s arrangement could not be read"), e)
            })?;
            let declared = channel_count("ports", &what, info.channels)?;
            if mask.channels() != declared {
                return Err(Error::new(
                    ErrorKind::Malformed,
                    format!(
                        "ports: {what} declares {} channels and an arrangement of {}",
                        declared.count(),
                        mask.channels().count()
                    ),
                ));
            }
            let channels: ChannelMap = speakers::channel_map(mask);
            Ok(AudioPort {
                name: info.name,
                role: if info.kind == BusType::Main {
                    Role::Main
                } else {
                    Role::Aux
                },
                channels,
                default_active: info.flags.contains(BusFlags::DEFAULT_ACTIVE),
            })
        })
        .collect()
}

fn events(plugin: &mut Plugin<Inactive>, direction: Direction) -> Result<Vec<EventPort>, Error> {
    buses(plugin, MediaType::Event, direction)?
        .into_iter()
        .enumerate()
        .map(|(index, info)| {
            let what = format!("event {} bus {index}", name(direction));
            Ok(EventPort {
                channels: channel_count("ports", &what, info.channels)?,
                name: info.name,
            })
        })
        .collect()
}
