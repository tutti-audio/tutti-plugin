use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_plugin_types::{AudioPort, Error, EventPort, Ports, Role};
use tutti_vst3::{BusFlags, BusInfo, BusType, Direction, Inactive, MediaType, Plugin, SpeakerMask};

use crate::vst3::error_map;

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
    let call = format!("ports: {kind} {direction} bus");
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
    Ok(buses(plugin, MediaType::Audio, direction)?
        .into_iter()
        .map(|info| AudioPort {
            channels: channel_map(info.arrangement, info.channels),
            role: if info.kind == BusType::Main {
                Role::Main
            } else {
                Role::Aux
            },
            default_active: info.flags.contains(BusFlags::DEFAULT_ACTIVE),
            name: info.name,
        })
        .collect())
}

/// What a bus carries: the speakers of its arrangement, or `Discrete` with the count the bus declares when the
/// plugin gives no arrangement or one of another count (a buffer is sized by the declared count, as the SDK's host
/// sizes it).
fn channel_map(arrangement: Option<SpeakerMask>, channels: ChannelCount) -> ChannelMap {
    arrangement
        .filter(|mask| mask.channels() == channels)
        .map_or(ChannelMap::Discrete(channels), ChannelMap::from)
}

fn events(plugin: &mut Plugin<Inactive>, direction: Direction) -> Result<Vec<EventPort>, Error> {
    buses(plugin, MediaType::Event, direction)?
        .into_iter()
        .map(|info| {
            Ok(EventPort {
                channels: info.channels,
                name: info.name,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bus_with_no_arrangement_or_one_of_another_count_is_discrete_at_its_declared_count() {
        let two = ChannelCount::STEREO;
        assert_eq!(
            channel_map(Some(SpeakerMask::STEREO), two),
            ChannelMap::STEREO
        );
        assert_eq!(channel_map(None, two), ChannelMap::Discrete(two));
        assert_eq!(
            channel_map(Some(SpeakerMask::MONO), two),
            ChannelMap::Discrete(two)
        );
    }
}
