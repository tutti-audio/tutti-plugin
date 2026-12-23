//! CLAP's note names (`note-name.h`).

use tutti_clap::{Main, Plugin};
use tutti_plugin_types::{Error, NoteName};

use crate::clap::error_map;

pub(crate) fn note_names<S: Main>(plugin: &mut Plugin<S>) -> Result<Vec<NoteName>, Error> {
    let Some(view) = plugin.note_name() else {
        return Ok(Vec::new());
    };
    view.note_names()
        .enumerate()
        .map(|(index, item)| {
            let note = item.map_err(|e| {
                error_map::clap(format!("note_names: name {index} could not be read"), e)
            })?;
            Ok(NoteName {
                name: note.name,
                port: note.port.and_then(|port| u16::try_from(port.get()).ok()),
                channel: note.channel.map(|channel| u16::from(channel.get())),
                key: note.key,
            })
        })
        .collect()
}
