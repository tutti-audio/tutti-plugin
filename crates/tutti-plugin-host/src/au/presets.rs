//! Presets: an `.aupreset` file, or one of the developer's own by its number.

use std::fs;

use tutti_au::{Component, Plugin, State};
use tutti_plugin_types::{Error, ErrorKind, PresetLocation};

use crate::au::plugin::no_nul;
use crate::au::{error_map, state};

pub(crate) fn load<S: State>(
    unit: &mut Plugin<S>,
    owner: Option<Component>,
    location: &PresetLocation,
    key: Option<&str>,
) -> Result<(), Error> {
    if let Some(key) = key {
        no_nul("load_preset: the key holds a NUL", key)?;
    }
    let not_loaded = |e| error_map::au("load_preset: the preset was not loaded", e);
    match location {
        PresetLocation::File(path) => {
            no_nul("load_preset: the path holds a NUL", &path.to_string_lossy())?;
            let bytes = fs::read(path).map_err(|e| {
                let path = path.display();
                Error::new(ErrorKind::Io, format!("load_preset: {path} was not read"))
                    .with_source(e)
            })?;
            let refused = "load_preset: the preset is not this Audio Unit's";
            state::check_unit(owner, &bytes, refused)?;
            unit.set_full_state(&bytes).map_err(not_loaded)
        }
        PresetLocation::Plugin => {
            let preset = unit
                .factory_presets()
                .into_iter()
                .find(|preset| key.is_some_and(|key| preset.number.to_string() == key))
                .ok_or_else(|| {
                    let key = key.unwrap_or_default();
                    Error::new(
                        ErrorKind::NotFound,
                        format!("load_preset: the plugin has no preset number `{key}`"),
                    )
                })?;
            unit.set_current_preset(&preset).map_err(not_loaded)
        }
    }
}
