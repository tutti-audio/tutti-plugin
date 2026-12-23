//! CLAP's track (`track-info.h`): the host keeps it for the plugin's `get` and says it `changed`.

use tutti_clap::{Main, Plugin, TrackInfo as Binding};
use tutti_plugin_types::{Error, TrackInfo};

use crate::clap::error_map;

pub(crate) fn set<S: Main>(plugin: &mut Plugin<S>, track: &TrackInfo) -> Result<(), Error> {
    let mut info = Binding::default();
    if let Some(name) = &track.name {
        info = info.with_name(name);
    }
    if let Some(color) = track.color {
        info = info.with_color(color);
    }
    plugin
        .update_track_info(Some(info))
        .map_err(|e| error_map::clap("set_track: the track was not set", e))
}
