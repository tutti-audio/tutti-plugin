//! `clap.audio-ports-config` and `clap.audio-ports-config-info`: the main ports both stereo or both mono, and both
//! mono with a second, stereo, output. The aux input is as it is in each.

use std::ffi::c_void;

use clap_sys::ext::audio_ports::{CLAP_PORT_MONO, CLAP_PORT_STEREO, clap_audio_port_info};
use clap_sys::ext::audio_ports_config::{
    clap_audio_ports_config, clap_plugin_audio_ports_config, clap_plugin_audio_ports_config_info,
};
use clap_sys::id::{CLAP_INVALID_ID, clap_id};
use clap_sys::plugin::clap_plugin;

use super::plugin::Instance;
use super::{fill, ports};
use crate::core::trigger;

/// A configuration: its id, its name, the channels of each main port and whether it has the second output.
struct Config {
    id: clap_id,
    name: &'static str,
    main_channels: u32,
    second_output: bool,
}

/// Stereo first, as the plugin is made; mono with the second output before mono without it.
static CONFIGS: [Config; 3] = [
    Config {
        id: 10,
        name: "Stereo",
        main_channels: 2,
        second_output: false,
    },
    Config {
        id: 12,
        name: "Mono with a second output",
        main_channels: 1,
        second_output: true,
    },
    Config {
        id: 11,
        name: "Mono",
        main_channels: 1,
        second_output: false,
    },
];

static TABLE: clap_plugin_audio_ports_config = clap_plugin_audio_ports_config {
    count: Some(count),
    get: Some(get),
    select: Some(select),
};
static INFO: clap_plugin_audio_ports_config_info = clap_plugin_audio_ports_config_info {
    current_config: Some(current),
    get: Some(port),
};

pub(super) fn table() -> *const c_void {
    (&raw const TABLE).cast()
}

pub(super) fn info_table() -> *const c_void {
    (&raw const INFO).cast()
}

fn find(id: clap_id) -> Option<&'static Config> {
    CONFIGS.iter().find(|config| config.id == id)
}

unsafe extern "C" fn count(plugin: *const clap_plugin) -> u32 {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let core = &unsafe { Instance::of(plugin) }.core;
    CONFIGS.len() as u32 + u32::from(core.trigger() == trigger::PORT_CONFIGS_UNREADABLE)
}

unsafe extern "C" fn get(
    _plugin: *const clap_plugin,
    index: u32,
    out: *mut clap_audio_ports_config,
) -> bool {
    // SAFETY: the host passes a writable config or null.
    let (Some(out), Some(config)) = (unsafe { out.as_mut() }, CONFIGS.get(index as usize)) else {
        return false;
    };
    let port_type = if config.main_channels == 1 {
        CLAP_PORT_MONO
    } else {
        CLAP_PORT_STEREO
    }
    .as_ptr();
    out.id = config.id;
    fill(&mut out.name, config.name);
    out.input_port_count = 2;
    out.output_port_count = 1 + u32::from(config.second_output);
    out.has_main_input = true;
    out.main_input_channel_count = config.main_channels;
    out.main_input_port_type = port_type;
    out.has_main_output = true;
    out.main_output_channel_count = config.main_channels;
    out.main_output_port_type = port_type;
    true
}

/// Selecting a configuration asks both main ports for its channels, which the transcript records as any layout, and
/// which the script refuses or ignores as any layout; the second output comes or goes with it.
unsafe extern "C" fn select(plugin: *const clap_plugin, id: clap_id) -> bool {
    let Some(config) = find(id) else {
        return false;
    };
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let core = &unsafe { Instance::of(plugin) }.core;
    core.select_ports(config.main_channels, config.second_output)
}

/// The configuration the ports are as, or `CLAP_INVALID_ID` when they are as none.
unsafe extern "C" fn current(plugin: *const clap_plugin) -> clap_id {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let core = &unsafe { Instance::of(plugin) }.core;
    CONFIGS
        .iter()
        .find(|config| {
            config.second_output == core.second_output()
                && [true, false]
                    .iter()
                    .all(|&is_input| core.main_channels(is_input) == config.main_channels)
        })
        .map_or(CLAP_INVALID_ID, |config| config.id)
}

unsafe extern "C" fn port(
    plugin: *const clap_plugin,
    config_id: clap_id,
    index: u32,
    is_input: bool,
    info: *mut clap_audio_port_info,
) -> bool {
    // SAFETY: the host passes a writable info or null.
    let (Some(info), Some(config)) = (unsafe { info.as_mut() }, find(config_id)) else {
        return false;
    };
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let instance = unsafe { Instance::of(plugin) };
    let ports = ports::Shape {
        main_channels: config.main_channels,
        second_output: config.second_output,
    };
    ports::fill_port(instance, index, is_input, ports, info)
}
