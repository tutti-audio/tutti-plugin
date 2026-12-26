//! The binding's queue of main-thread events: how preset loads went (`preset-load.h`) and
//! `params.clear` (`params.h`).

use tutti_clap::{HostEvent, Main, ParamClear, Plugin, PresetLocationOwned};
use tutti_plugin_types::{Notice, ParamId, PresetLocation};

use crate::notices::PendingNotices;

/// Takes the queued events as notices: the last of each about presets, and one request to clear per
/// parameter.
pub(crate) fn read<S: Main>(plugin: &mut Plugin<S>, raised: &mut PendingNotices) {
    for event in plugin.host_events() {
        match event {
            // Whatever the id: a plugin asks this of a parameter it has just removed.
            HostEvent::ParamsClear { param_id, flags } => {
                raised.param_clears.extend(clear(param_id, flags));
            }
            HostEvent::PresetLoaded { location, load_key } => {
                if let Some(location) = owned(location) {
                    raised.preset_loaded = Some(Notice::PresetLoaded {
                        location,
                        key: load_key,
                    });
                }
            }
            HostEvent::PresetError {
                location,
                load_key,
                os_error,
                message,
            } => {
                if let Some(location) = owned(location) {
                    raised.preset_failed = Some(Notice::PresetFailed {
                        location,
                        key: load_key,
                        os_error: (os_error != 0).then_some(os_error),
                        message,
                    });
                }
            }
            _ => {}
        }
    }
}

/// `CLAP_PARAM_CLEAR_ALL` is every reference to the parameter, so both of those a host has. A flag
/// named after this was written is some other reference, which the notice cannot name: alone it
/// asks for nothing here.
fn clear(id: ParamId, flags: ParamClear) -> Option<Notice> {
    let automation = flags.intersects(ParamClear::ALL | ParamClear::AUTOMATIONS);
    let modulation = flags.intersects(ParamClear::ALL | ParamClear::MODULATIONS);
    (automation || modulation).then_some(Notice::ParamClearRequested {
        id,
        automation,
        modulation,
    })
}

/// `None` for a kind of location named after this was written, which CLAP 1.2 has none of.
fn owned(location: PresetLocationOwned) -> Option<PresetLocation> {
    match location {
        PresetLocationOwned::File(path) => Some(PresetLocation::File(path)),
        PresetLocationOwned::Plugin => Some(PresetLocation::Plugin),
        _ => None,
    }
}
