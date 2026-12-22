//! A channel layout asked of a VST 3 plugin, through `setBusArrangements`.

use tutti_plugin_types::{Direction, Error, ErrorKind, Layout, Ports};
use tutti_vst3::{Direction as Wire, Inactive, Plugin, SpeakerMask};

use super::speakers;
use crate::error_map;

/// Offers the plugin an arrangement per audio bus, both directions complete: the one asked of a bus the layout gives
/// other channels, and the one it has now for every other bus (a list with a bus left out, or empty, crashes some
/// plugins). What the plugin answers is not trusted: the caller reads the arrangements back.
pub(crate) fn request_layout(
    plugin: &mut Plugin<Inactive>,
    ports: &Ports,
    layout: &Layout,
) -> Result<(), Error> {
    let mut lists = [(Direction::Input, Wire::Input, &ports.audio_inputs), (
        Direction::Output,
        Wire::Output,
        &ports.audio_outputs,
    )]
    .into_iter()
    .map(|(direction, wire, declared)| {
        declared
            .iter()
            .enumerate()
            .map(|(index, port)| match layout.get(direction, index) {
                Some(asked) if *asked != port.channels => speakers::mask(*asked).ok_or_else(|| {
                    Error::new(
                        ErrorKind::Unsupported,
                        format!(
                            "activate: audio {direction} bus {index}: no VST 3 arrangement is {asked:?}"
                        ),
                    )
                }),
                _ => kept(plugin, wire, index).map_err(|e| {
                    error_map::vst3(
                        format!("activate: audio {direction} bus {index}'s arrangement could not be read"),
                        e,
                    )
                }),
            })
            .collect::<Result<Vec<SpeakerMask>, Error>>()
    });
    let inputs = lists.next().expect("one list per direction")?;
    let outputs = lists.next().expect("one list per direction")?;
    plugin
        .set_bus_arrangements(&inputs, &outputs)
        .map(drop)
        .map_err(|e| error_map::vst3("activate: the layout could not be applied", e))
}

/// The arrangement sent for a bus nothing else is asked of: the one it has, and never the empty one, which crashes
/// some plugins. The binding refuses an empty arrangement on a bus that declares channels, so an empty one here is a bus
/// that declares none, which no arrangement matches: it is sent mono, the smallest there is.
fn kept(
    plugin: &Plugin<Inactive>,
    wire: Wire,
    index: usize,
) -> Result<SpeakerMask, tutti_vst3::Error> {
    let current = plugin.bus_arrangement(wire, index)?;
    Ok(if current == SpeakerMask::EMPTY {
        SpeakerMask::MONO
    } else {
        current
    })
}
