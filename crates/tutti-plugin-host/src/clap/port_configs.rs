//! A channel layout asked of a CLAP plugin through `audio-ports-config`: one of its ready-made configurations.

use tutti_buffers::{ChannelCount, ChannelMap, MAX_CHANNELS};
use tutti_clap::{
    AudioPortsConfig, ConfigurationRequest, Direction as Wire, Id, Inactive, Plugin,
    PluginAudioPortsConfig, PluginAudioPortsConfigInfo, PortType,
};
use tutti_plugin_types::{Direction, Error, ErrorKind, Layout, PortRole, Ports};

use crate::clap::error_map;

/// Selects the first configuration, in the plugin's order, that fits `layout`. A configuration that cannot be read
/// fails the call.
pub(crate) fn select(
    plugin: &mut Plugin<Inactive>,
    ports: &Ports,
    layout: &Layout,
) -> Result<(), Error> {
    let configs = configs(plugin)?;
    let id = first_fit(plugin, &configs, ports, layout)?.ok_or_else(|| {
        Error::new(
            ErrorKind::Refused,
            "activate: no port configuration of the plugin fits the layout",
        )
    })?;
    view(plugin)?
        .select(id)
        .map_err(|e| error_map::clap("activate: the layout could not be applied", e))
}

fn view(plugin: &mut Plugin<Inactive>) -> Result<PluginAudioPortsConfig<'_, Inactive>, Error> {
    plugin.audio_ports_config().ok_or_else(|| {
        Error::new(
            ErrorKind::Unsupported,
            "activate: the plugin cannot change its port layout",
        )
    })
}

fn configs(plugin: &mut Plugin<Inactive>) -> Result<Vec<AudioPortsConfig>, Error> {
    view(plugin)?
        .configs()
        .collect::<Result<_, _>>()
        .map_err(|e| error_map::clap("activate: a port configuration could not be read", e))
}

/// The first of `configs` that fits `layout`: each port is compared when the plugin has `audio-ports-config-info`, and
/// the main ports alone when it has not.
fn first_fit(
    plugin: &mut Plugin<Inactive>,
    configs: &[AudioPortsConfig],
    ports: &Ports,
    layout: &Layout,
) -> Result<Option<Id>, Error> {
    let info = plugin.audio_ports_config_info();
    for config in configs.iter().filter(|config| counts_fit(config, layout)) {
        let fits = match &info {
            Some(info) => each_port_fits(info, config.id, layout)?,
            None => main_ports_fit(config, ports, layout),
        };
        if fits {
            return Ok(Some(config.id));
        }
    }
    Ok(None)
}

/// Whether `config` has as many ports of each direction as `layout` has entries.
fn counts_fit(config: &AudioPortsConfig, layout: &Layout) -> bool {
    [
        (config.input_port_count, layout.inputs()),
        (config.output_port_count, layout.outputs()),
    ]
    .into_iter()
    .all(|(count, entries)| usize::try_from(count) == Ok(entries.len()))
}

/// Whether every port `layout` gives channels has them in the configuration `id`.
fn each_port_fits(
    info: &PluginAudioPortsConfigInfo<'_, Inactive>,
    id: Id,
    layout: &Layout,
) -> Result<bool, Error> {
    for (direction, wire, entries) in [
        (Direction::Input, Wire::Input, layout.inputs()),
        (Direction::Output, Wire::Output, layout.outputs()),
    ] {
        for (index, entry) in entries.iter().enumerate() {
            let Some(asked) = entry else { continue };
            let at = u32::try_from(index).unwrap_or(u32::MAX);
            let port = info.port(id, at, wire).map_err(|e| {
                error_map::clap(
                    format!(
                        "activate: audio {direction} port {index} of a port configuration could not be read"
                    ),
                    e,
                )
            })?;
            let has = port.channel_map();
            if !carries(has, port.port_type.as_ref(), port.channel_count, asked) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Whether the main ports of `config` have the channels `layout` gives the plugin's main ports.
fn main_ports_fit(config: &AudioPortsConfig, ports: &Ports, layout: &Layout) -> bool {
    [
        (Direction::Input, &ports.audio_inputs, &config.main_input),
        (Direction::Output, &ports.audio_outputs, &config.main_output),
    ]
    .into_iter()
    .all(|(direction, declared, main)| {
        declared
            .iter()
            .position(|port| port.role == PortRole::Main)
            .and_then(|index| layout.get(direction, index))
            .is_none_or(|asked| {
                main.as_ref().is_some_and(|main| {
                    let has = main.channel_map();
                    carries(has, main.port_type.as_ref(), main.channel_count, &asked)
                })
            })
    })
}

/// Whether a configuration's port carries `asked`. `has` is the port's map where its type and channel count say it.
/// Where they do not (a surround or ambisonic port), the port carries `asked` when it has the type and the channel count
/// a request for `asked` has.
fn carries(
    has: Option<ChannelMap>,
    port_type: Option<&PortType>,
    channel_count: ChannelCount,
    asked: &ChannelMap,
) -> bool {
    if let Some(has) = has {
        return has == *asked;
    }
    let mut surround = [0; MAX_CHANNELS];
    // The type and the count of a request are the same for any port.
    ConfigurationRequest::from_channel_map(Wire::Input, 0, asked, &mut surround).is_some_and(
        |request| request.port_type.as_ref() == port_type && request.channel_count == channel_count,
    )
}

#[cfg(test)]
mod tests {
    use tutti_buffers::{AmbisonicFormat, AmbisonicOrder, SoundSystem};

    use super::*;

    /// A surround or ambisonic port, whose channels its type and count do not say, carries a map of that type and
    /// count.
    #[test]
    fn a_port_only_an_extension_describes_is_compared_by_type_and_count() {
        let five_one = ChannelMap::from(SoundSystem::Surround51);
        let ambix = ChannelMap::Ambisonic(AmbisonicFormat::ambix(
            AmbisonicOrder::new(1).expect("first order"),
        ));
        let discrete = |count| ChannelMap::Discrete(ChannelCount::from_count(count));
        let surround = |count, asked: &ChannelMap| {
            let count = ChannelCount::from_count(count);
            carries(None, Some(&PortType::Surround), count, asked)
        };
        assert!(surround(6, &five_one));
        assert!(!surround(8, &five_one));
        assert!(!surround(6, &discrete(6)));
        let four = ChannelCount::from_count(4);
        assert!(carries(None, Some(&PortType::Ambisonic), four, &ambix));
        assert!(!carries(None, Some(&PortType::Surround), four, &ambix));
    }
}
