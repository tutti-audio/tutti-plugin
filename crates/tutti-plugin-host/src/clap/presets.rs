//! CLAP's preset loading (`preset-load.h`): the plugin reads the preset itself, and says how it went through the
//! host's `loaded` and `on_error`.

use tutti_clap::{Main, Plugin, PresetLocation as Location};
use tutti_plugin_types::{Error, ErrorKind, PresetLocation};

use crate::clap::error_map;

pub(crate) fn load<S: Main>(
    plugin: &mut Plugin<S>,
    location: &PresetLocation,
    key: Option<&str>,
) -> Result<(), Error> {
    let view = plugin.preset_load().ok_or_else(|| {
        Error::new(
            ErrorKind::Unsupported,
            "load_preset: the plugin has no `clap.preset-load`",
        )
    })?;
    let location = match location {
        PresetLocation::File(path) => Location::File(path),
        PresetLocation::Plugin => Location::Plugin,
    };
    view.from_location(location, key)
        .map_err(|e| error_map::clap("load_preset: the preset was not loaded", e))
}
