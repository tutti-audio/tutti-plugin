//! VST 3's channel context (`ivstchannelcontextinfo.h`): pushed to an edit controller that listens
//! (`IInfoListener`).

use tutti_plugin_types::{Error, TrackInfo};
use tutti_vst3::{ChannelContext, Main, Plugin};

use crate::vst3::error_map;

pub(crate) fn set<S: Main>(plugin: &mut Plugin<S>, track: &TrackInfo) -> Result<(), Error> {
    // Refused whether or not the plugin listens, as CLAP's is.
    if track.name.as_ref().is_some_and(|name| name.contains('\0')) {
        return Err(Error::new(
            tutti_plugin_types::ErrorKind::InvalidInput,
            "set_track: the track name holds a NUL",
        ));
    }
    let Some(mut listener) = plugin.channel_context() else {
        return Ok(());
    };
    let mut context = ChannelContext::new();
    if let Some(name) = &track.name {
        context = context.with_name(name);
    }
    if let Some(color) = track.color {
        context = context.with_color(color);
    }
    listener
        .set(&context)
        .map_err(|e| error_map::vst3("set_track: the track was not set", e))
}
