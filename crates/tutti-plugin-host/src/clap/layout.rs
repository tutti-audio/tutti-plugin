//! A channel layout asked of a CLAP plugin, through `configurable-audio-ports`.

use tutti_buffers::{AmbisonicNormalization, AmbisonicOrdering, ChannelMap, Speaker};
use tutti_clap::{
    AmbisonicConfig, AmbisonicNormalization as Scaling, AmbisonicOrdering as Order,
    ConfigurationRequest, Direction as Wire, Inactive, Plugin, PortDetails, PortType,
    SurroundChannel,
};
use tutti_plugin_types::{Direction, Error, ErrorKind, Layout, Ports};

use crate::activate::differing;
use crate::error_map;

/// What a request says about one port's channels.
#[derive(Debug, PartialEq)]
struct Shape {
    count: u32,
    port_type: Option<PortType>,
    surround: Vec<u8>,
    ambisonic: Option<AmbisonicConfig>,
}

/// The CLAP form of `map`: mono and stereo are port types of their own, other speaker maps are surround maps, ambisonic
/// formats a configuration and discrete channels a count alone. `None` for a map CLAP cannot say.
fn shape(map: ChannelMap) -> Option<Shape> {
    let mut shape = Shape {
        count: u32::try_from(map.channels().count()).ok()?,
        port_type: None,
        surround: Vec::new(),
        ambisonic: None,
    };
    match map {
        ChannelMap::MONO => shape.port_type = Some(PortType::Mono),
        ChannelMap::STEREO => shape.port_type = Some(PortType::Stereo),
        ChannelMap::Speakers(speakers) => {
            shape.port_type = Some(PortType::Surround);
            shape.surround = speakers
                .as_slice()
                .iter()
                .map(|&speaker| surround_id(speaker))
                .collect::<Option<_>>()?;
        }
        ChannelMap::Ambisonic(format) => {
            let order = match format.ordering() {
                AmbisonicOrdering::FuMa => Order::FuMa,
                AmbisonicOrdering::Acn => Order::Acn,
            };
            let scaling = match format.normalization() {
                AmbisonicNormalization::MaxN => Scaling::MaxN,
                AmbisonicNormalization::Sn3d => Scaling::Sn3d,
                AmbisonicNormalization::N3d => Scaling::N3d,
                AmbisonicNormalization::Sn2d => Scaling::Sn2d,
                AmbisonicNormalization::N2d => Scaling::N2d,
                _ => return None,
            };
            shape.port_type = Some(PortType::Ambisonic);
            shape.ambisonic = Some(AmbisonicConfig::new(order, scaling));
        }
        ChannelMap::Discrete(_) => {}
    }
    Some(shape)
}

/// CLAP's surround channel id of a speaker.
fn surround_id(speaker: Speaker) -> Option<u8> {
    (0..=u8::MAX).find(|&id| {
        SurroundChannel::try_from(id).is_ok_and(|channel| Speaker::from(channel) == speaker)
    })
}

/// Asks the plugin for the channels of every port the layout gives channels it does not declare. The caller reads the
/// ports again to see what it granted.
pub(crate) fn request_layout(
    plugin: &mut Plugin<Inactive>,
    ports: &Ports,
    layout: &Layout,
) -> Result<(), Error> {
    let shapes = differing(ports, layout)
        .map(|(direction, index, asked, _)| {
            let shape = shape(asked).ok_or_else(|| {
                Error::new(
                    ErrorKind::Unsupported,
                    format!("activate: audio {direction} port {index}: CLAP cannot say {asked:?}"),
                )
            })?;
            Ok((direction, index, shape))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let requests: Vec<ConfigurationRequest<'_>> = shapes
        .iter()
        .map(|(direction, index, shape)| {
            let wire = match direction {
                Direction::Input => Wire::Input,
                Direction::Output => Wire::Output,
            };
            let at = u32::try_from(*index).unwrap_or(u32::MAX);
            let mut request = ConfigurationRequest::new(wire, at, shape.count);
            if let Some(port_type) = &shape.port_type {
                request = request.with_port_type(port_type.clone());
            }
            if let Some(config) = shape.ambisonic {
                request = request.with_details(PortDetails::Ambisonic(config));
            } else if !shape.surround.is_empty() {
                request = request.with_details(PortDetails::Surround(&shape.surround));
            }
            request
        })
        .collect();
    let failed = |e| error_map::clap("activate: the layout could not be applied", e);
    let Some(view) = plugin.configurable_audio_ports() else {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "activate: the plugin cannot change its port layout",
        ));
    };
    if !view.can_apply_configuration(&requests).map_err(failed)? {
        return Err(Error::new(
            ErrorKind::Refused,
            "activate: the plugin declines the layout",
        ));
    }
    view.apply_configuration(&requests).map_err(failed)
}

#[cfg(test)]
mod tests {
    use tutti_buffers::{AmbisonicFormat, AmbisonicOrder, ChannelCount, SpeakerArrangement};

    use super::*;

    #[test]
    fn mono_stereo_and_discrete_are_a_port_type_or_a_count() {
        let mono = shape(ChannelMap::MONO).unwrap();
        assert_eq!((mono.count, mono.port_type), (1, Some(PortType::Mono)));
        let stereo = shape(ChannelMap::STEREO).unwrap();
        assert_eq!(
            (stereo.count, stereo.port_type),
            (2, Some(PortType::Stereo))
        );
        let three = shape(ChannelMap::Discrete(ChannelCount::from(3))).unwrap();
        assert_eq!((three.count, three.port_type), (3, None));
    }

    #[test]
    fn a_five_one_map_is_a_surround_request_in_its_own_channel_order() {
        use Speaker::*;
        let map = SpeakerArrangement::new(vec![
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
        ])
        .unwrap();
        let found = shape(ChannelMap::Speakers(map)).unwrap();
        assert_eq!(found.port_type, Some(PortType::Surround));
        // CLAP_SURROUND_FL, FR, FC, LFE, BL, BR are 0 to 5.
        assert_eq!(found.surround, [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn an_ambisonic_map_is_an_ambisonic_request_of_its_ordering_and_scaling() {
        let format = AmbisonicFormat::ambix(AmbisonicOrder::new(1).unwrap());
        let found = shape(ChannelMap::Ambisonic(format)).unwrap();
        assert_eq!(
            (found.count, found.port_type),
            (4, Some(PortType::Ambisonic))
        );
        assert_eq!(
            found.ambisonic,
            Some(AmbisonicConfig::new(Order::Acn, Scaling::Sn3d))
        );
    }
}
