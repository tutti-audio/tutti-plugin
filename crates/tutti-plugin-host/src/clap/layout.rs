//! A channel layout asked of a CLAP plugin: through `configurable-audio-ports`, or for a plugin
//! without it through one of the ready-made configurations of `audio-ports-config`.

use tutti_buffers::MAX_CHANNELS;
use tutti_clap::{ConfigurationRequest, Direction as Wire, Inactive, Plugin};
use tutti_plugin_types::{Direction, Error, ErrorKind, Layout, Ports};

use crate::activate::differing;
use crate::clap::{error_map, port_configs};

/// Asks the plugin for the channels of every port the layout gives channels it does not declare.
/// The caller reads the ports again to see what it granted.
pub(crate) fn request_layout(
    plugin: &mut Plugin<Inactive>,
    ports: &Ports,
    layout: &Layout,
) -> Result<(), Error> {
    let asked: Vec<_> = differing(ports, layout).collect();
    // A request's surround map is borrowed: one per port asked.
    let mut surrounds = vec![[0; MAX_CHANNELS]; asked.len()];
    let requests = asked
        .iter()
        .zip(&mut surrounds)
        .map(|(&(direction, index, map, _), surround)| {
            let wire = match direction {
                Direction::Input => Wire::Input,
                Direction::Output => Wire::Output,
            };
            let at = u32::try_from(index).unwrap_or(u32::MAX);
            ConfigurationRequest::from_channel_map(wire, at, &map, surround).ok_or_else(|| {
                Error::new(
                    ErrorKind::Unsupported,
                    format!("activate: audio {direction} port {index}: CLAP cannot say {map:?}"),
                )
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let failed = |e| error_map::clap("activate: the layout could not be applied", e);
    let Some(view) = plugin.configurable_audio_ports() else {
        return port_configs::select_for_layout(plugin, ports, layout);
    };
    if !view.can_apply_configuration(&requests).map_err(failed)? {
        return Err(Error::new(
            ErrorKind::Refused,
            "activate: the plugin declines the layout",
        ));
    }
    view.apply_configuration(&requests).map_err(failed)
}
