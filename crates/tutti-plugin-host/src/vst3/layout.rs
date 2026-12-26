//! A channel layout asked of a VST 3 plugin, through `setBusArrangements`.

use tutti_plugin_types::{Error, ErrorKind, Layout, Ports};
use tutti_vst3::{Direction as Wire, Inactive, Plugin, SpeakerMask};

use crate::activate::differing;
use crate::vst3::error_map;

/// Offers the plugin the arrangement of each audio bus the layout gives other channels than it
/// declares; the binding sends the others at the arrangement they have. What the plugin answers is
/// not trusted: the caller reads the arrangements back.
pub(crate) fn request_layout(
    plugin: &mut Plugin<Inactive>,
    ports: &Ports,
    layout: &Layout,
) -> Result<(), Error> {
    let changes = differing(ports, layout)
        .map(|(direction, index, asked, _)| {
            let mask = SpeakerMask::try_from(asked).map_err(|e| {
                Error::new(
                    ErrorKind::Unsupported,
                    format!(
                        "activate: audio {direction} bus {index}: no VST 3 arrangement is {asked:?}"
                    ),
                )
                .with_source(e)
            })?;
            let wire = match direction {
                tutti_plugin_types::Direction::Input => Wire::Input,
                tutti_plugin_types::Direction::Output => Wire::Output,
            };
            Ok((wire, index, mask))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    plugin
        .propose_arrangements(&changes)
        .map(drop)
        .map_err(|e| error_map::vst3("activate: the layout could not be applied", e))
}
