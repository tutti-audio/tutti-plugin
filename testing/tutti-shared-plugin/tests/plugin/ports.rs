use clap_sys::ext::audio_ports::{
    CLAP_AUDIO_PORT_IS_MAIN, CLAP_AUDIO_PORT_SUPPORTS_64BITS, CLAP_EXT_AUDIO_PORTS, CLAP_PORT_MONO,
    CLAP_PORT_STEREO, clap_audio_port_info, clap_plugin_audio_ports,
};
use clap_sys::ext::audio_ports_activation::{
    CLAP_EXT_AUDIO_PORTS_ACTIVATION, clap_plugin_audio_ports_activation,
};
use clap_sys::ext::audio_ports_config::{
    CLAP_EXT_AUDIO_PORTS_CONFIG, CLAP_EXT_AUDIO_PORTS_CONFIG_INFO,
    CLAP_EXT_AUDIO_PORTS_CONFIG_INFO_COMPAT, clap_audio_ports_config,
    clap_plugin_audio_ports_config, clap_plugin_audio_ports_config_info,
};
use clap_sys::ext::configurable_audio_ports::{
    CLAP_EXT_CONFIGURABLE_AUDIO_PORTS, clap_audio_port_configuration_request,
    clap_plugin_configurable_audio_ports,
};
use clap_sys::ext::note_ports::{CLAP_EXT_NOTE_PORTS, clap_note_port_info, clap_plugin_note_ports};

use crate::host::{Plugin, text};
use crate::state::blob;
use std::ffi::CStr;

/// Main, and 64-bit audio taken.
const MAIN_64: u32 = CLAP_AUDIO_PORT_IS_MAIN | CLAP_AUDIO_PORT_SUPPORTS_64BITS;

fn audio(plugin: &Plugin, is_input: bool, index: u32) -> Option<(u32, u32, String)> {
    let ports: &clap_plugin_audio_ports = plugin.ext(CLAP_EXT_AUDIO_PORTS).expect("audio ports");
    // SAFETY: a zeroed info is valid to fill; the instance is live.
    let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
    // SAFETY: the instance is live and `info` is writable.
    unsafe { ports.get.expect("get")(plugin.raw(), index, is_input, &mut info) }
        // SAFETY: the plugin sets a NUL-terminated static port type.
        .then(|| {
            (
                info.flags,
                info.channel_count,
                // SAFETY: the plugin sets a NUL-terminated static port type.
                unsafe { CStr::from_ptr(info.port_type) }
                    .to_str()
                    .unwrap()
                    .to_owned(),
            )
        })
}

#[test]
fn the_audio_ports_are_the_declared_ones() {
    let plugin = Plugin::new();
    let ports: &clap_plugin_audio_ports = plugin.ext(CLAP_EXT_AUDIO_PORTS).expect("audio ports");
    // SAFETY: the instance is live.
    unsafe {
        assert_eq!(ports.count.expect("count")(plugin.raw(), true), 2);
        assert_eq!(ports.count.expect("count")(plugin.raw(), false), 1);
    }
    let stereo = CLAP_PORT_STEREO.to_str().unwrap();
    assert_eq!(
        audio(&plugin, true, 0),
        Some((MAIN_64, 2, stereo.to_owned()))
    );
    assert_eq!(
        audio(&plugin, true, 1),
        Some((
            CLAP_AUDIO_PORT_SUPPORTS_64BITS,
            1,
            CLAP_PORT_MONO.to_str().unwrap().to_owned()
        ))
    );
    assert_eq!(
        audio(&plugin, false, 0),
        Some((MAIN_64, 2, stereo.to_owned()))
    );
    assert_eq!(audio(&plugin, false, 1), None);
    // SAFETY: a zeroed info is valid to fill.
    let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
    // SAFETY: the instance is live and `info` is writable.
    assert!(unsafe { ports.get.expect("get")(plugin.raw(), 1, true, &mut info) });
    assert_eq!(text(&info.name), "Aux in");
}

#[test]
fn there_is_one_note_port_each_way() {
    let plugin = Plugin::new();
    let notes: &clap_plugin_note_ports = plugin.ext(CLAP_EXT_NOTE_PORTS).expect("note ports");
    // SAFETY: the instance is live; a zeroed info is valid to fill.
    unsafe {
        for is_input in [true, false] {
            assert_eq!(notes.count.expect("count")(plugin.raw(), is_input), 1);
            let mut info: clap_note_port_info = std::mem::zeroed();
            assert!(notes.get.expect("get")(
                plugin.raw(),
                0,
                is_input,
                &mut info
            ));
            assert!(!notes.get.expect("get")(
                plugin.raw(),
                1,
                is_input,
                &mut info
            ));
        }
    }
}

#[test]
fn switching_a_port_is_recorded() {
    let plugin = Plugin::new();
    let activation: &clap_plugin_audio_ports_activation = plugin
        .ext(CLAP_EXT_AUDIO_PORTS_ACTIVATION)
        .expect("activation");
    // SAFETY: the instance is live.
    unsafe {
        assert!(activation.set_active.expect("set_active")(
            plugin.raw(),
            true,
            1,
            true,
            32
        ));
        assert!(activation.set_active.expect("set_active")(
            plugin.raw(),
            false,
            0,
            false,
            32
        ));
        assert!(!activation.set_active.expect("set_active")(
            plugin.raw(),
            true,
            2,
            true,
            32
        ));
        assert!(!activation.can_activate_while_processing.expect("can")(
            plugin.raw()
        ));
    }
    let seen: Vec<(u32, f64)> = plugin
        .saved()
        .of(tutti_shared_plugin::transcript::Kind::PortActive)
        .map(|r| (r.id, r.value))
        .collect();
    // The output port's id carries 65536.
    assert_eq!(seen, [(1, 1.0), (65536, 0.0)]);
}

/// The aux input after the script word `word`: its id, channel count and port type (`None` for no type).
fn aux_after(word: u32) -> (u32, u32, Option<String>) {
    let plugin = Plugin::new();
    assert!(plugin.restore(&blob(word, [0.5; 6])));
    let ports: &clap_plugin_audio_ports = plugin.ext(CLAP_EXT_AUDIO_PORTS).expect("audio ports");
    // SAFETY: a zeroed info is valid to fill; the instance is live.
    let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
    // SAFETY: the instance is live and `info` is writable.
    assert!(unsafe { ports.get.expect("get")(plugin.raw(), 1, true, &mut info) });
    let kind = (!info.port_type.is_null()).then(|| {
        // SAFETY: a non-null port type is NUL-terminated and static.
        unsafe { CStr::from_ptr(info.port_type) }
            .to_str()
            .unwrap()
            .to_owned()
    });
    (info.id, info.channel_count, kind)
}

#[test]
fn the_script_changes_only_the_aux_input_the_bit_names() {
    let mono = Some("mono".to_owned());
    assert_eq!(aux_after(0), (1, 1, mono.clone()));
    // Bit 8: three channels of a port type no named map holds.
    assert_eq!(aux_after(0x100), (1, 3, Some("tutti.odd".to_owned())));
    // Bit 9: the invalid id, `CLAP_INVALID_ID`.
    assert_eq!(aux_after(0x200), (u32::MAX, 1, mono));
    // Bit 10: no port type.
    assert_eq!(aux_after(0x400), (1, 1, None));
}

#[test]
fn audio_ports_flag_64_bit_unless_scripted() {
    let flags = |word: u32| {
        let plugin = Plugin::new();
        assert!(plugin.restore(&blob(word, [0.5; 6])));
        let ports: &clap_plugin_audio_ports =
            plugin.ext(CLAP_EXT_AUDIO_PORTS).expect("audio ports");
        [(true, 0), (true, 1), (false, 0)].map(|(is_input, index)| {
            // SAFETY: a zeroed info is valid to fill.
            let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
            // SAFETY: the instance is live and `info` is writable.
            assert!(unsafe { ports.get.expect("get")(plugin.raw(), index, is_input, &mut info) });
            info.flags & CLAP_AUDIO_PORT_SUPPORTS_64BITS != 0
        })
    };
    assert_eq!(flags(0), [true; 3]);
    // Bit 12.
    assert_eq!(flags(0x1000), [false; 3]);
}

#[test]
fn a_main_port_takes_mono() {
    let plugin = Plugin::new();
    let ext: &clap_plugin_configurable_audio_ports = plugin
        .ext(CLAP_EXT_CONFIGURABLE_AUDIO_PORTS)
        .expect("configurable");
    let requests = [request(true, 0, 1), request(false, 0, 1)];
    // SAFETY: the instance is live and the list is valid.
    unsafe {
        assert!(ext.can_apply_configuration.expect("can")(
            plugin.raw(),
            requests.as_ptr(),
            2
        ));
        assert!(ext.apply_configuration.expect("apply")(
            plugin.raw(),
            requests.as_ptr(),
            2
        ));
    }
    let ports: &clap_plugin_audio_ports = plugin.ext(CLAP_EXT_AUDIO_PORTS).expect("audio ports");
    // SAFETY: a zeroed info is valid to fill.
    let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
    // SAFETY: the instance is live and `info` is writable.
    assert!(unsafe { ports.get.expect("get")(plugin.raw(), 0, true, &mut info) });
    assert_eq!(info.channel_count, 1);
    let asked: Vec<(u32, f64)> = plugin
        .saved()
        .of(tutti_shared_plugin::transcript::Kind::Layout)
        .map(|r| (r.id, r.value))
        .collect();
    assert_eq!(asked, [(0, 1.0), (65536, 1.0)]);
}

#[test]
fn the_script_changes_the_layout_extension() {
    // Bit 14 refuses, bit 15 says yes and keeps what it has, bit 16 has no extension.
    for (word, can, applied) in [(0x4000, false, false), (0x8000, true, true)] {
        let plugin = Plugin::new();
        assert!(plugin.restore(&blob(word, [0.5; 6])));
        let ext: &clap_plugin_configurable_audio_ports = plugin
            .ext(CLAP_EXT_CONFIGURABLE_AUDIO_PORTS)
            .expect("configurable");
        let requests = [request(true, 0, 1)];
        // SAFETY: the instance is live and the list is valid.
        unsafe {
            assert_eq!(
                ext.can_apply_configuration.expect("can")(plugin.raw(), requests.as_ptr(), 1),
                can
            );
            assert_eq!(
                ext.apply_configuration.expect("apply")(plugin.raw(), requests.as_ptr(), 1),
                applied
            );
        }
        let ports: &clap_plugin_audio_ports =
            plugin.ext(CLAP_EXT_AUDIO_PORTS).expect("audio ports");
        // SAFETY: a zeroed info is valid to fill.
        let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
        // SAFETY: the instance is live and `info` is writable.
        assert!(unsafe { ports.get.expect("get")(plugin.raw(), 0, true, &mut info) });
        assert_eq!(info.channel_count, 2, "{word:#x}");
    }
    let plugin = Plugin::new();
    assert!(plugin.restore(&blob(0x1_0000, [0.5; 6])));
    assert!(
        plugin
            .ext::<clap_plugin_configurable_audio_ports>(CLAP_EXT_CONFIGURABLE_AUDIO_PORTS)
            .is_none()
    );
}

fn request(is_input: bool, port: u32, channels: u32) -> clap_audio_port_configuration_request {
    clap_audio_port_configuration_request {
        is_input,
        port_index: port,
        channel_count: channels,
        port_type: std::ptr::null(),
        port_details: std::ptr::null(),
    }
}

/// A new plugin whose `Script` parameter is `trigger`, with the script word `word`.
fn triggered(word: u32, trigger: u8) -> Plugin {
    let plugin = Plugin::new();
    let mut values = [0.5; 6];
    // `Script`'s value, the fifth, times 255 is the trigger.
    values[4] = f64::from(trigger) / 255.0;
    assert!(plugin.restore(&blob(word, values)));
    plugin
}

/// The channels and port types of a configuration's main input and output.
fn main_ports(plugin: &Plugin, index: u32) -> (u32, u32, [(u32, String); 2]) {
    let ext: &clap_plugin_audio_ports_config =
        plugin.ext(CLAP_EXT_AUDIO_PORTS_CONFIG).expect("configs");
    // SAFETY: a zeroed config is valid to fill; the instance is live.
    let mut config: clap_audio_ports_config = unsafe { std::mem::zeroed() };
    // SAFETY: the instance is live and `config` is writable.
    assert!(unsafe { ext.get.expect("get")(plugin.raw(), index, &mut config) });
    assert_eq!(config.input_port_count, 2);
    assert!(config.has_main_input && config.has_main_output);
    let port = |channels, kind| {
        // SAFETY: the plugin sets a NUL-terminated static port type.
        let kind = unsafe { CStr::from_ptr(kind) };
        (channels, kind.to_str().unwrap().to_owned())
    };
    (
        config.id,
        config.output_port_count,
        [
            port(config.main_input_channel_count, config.main_input_port_type),
            port(
                config.main_output_channel_count,
                config.main_output_port_type,
            ),
        ],
    )
}

/// The channels of the port a configuration gives at `index`, or `None` for no such port.
fn config_port(plugin: &Plugin, config: u32, is_input: bool, index: u32) -> Option<u32> {
    let ext: &clap_plugin_audio_ports_config_info = plugin
        .ext(CLAP_EXT_AUDIO_PORTS_CONFIG_INFO)
        .expect("config info");
    // SAFETY: a zeroed info is valid to fill.
    let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
    // SAFETY: the instance is live and `info` is writable.
    unsafe { ext.get.expect("get")(plugin.raw(), config, index, is_input, &mut info) }
        .then_some(info.channel_count)
}

fn current_config(plugin: &Plugin) -> u32 {
    let ext: &clap_plugin_audio_ports_config_info = plugin
        .ext(CLAP_EXT_AUDIO_PORTS_CONFIG_INFO)
        .expect("config info");
    // SAFETY: the instance is live.
    unsafe { ext.current_config.expect("current")(plugin.raw()) }
}

fn select(plugin: &Plugin, id: u32) -> bool {
    let ext: &clap_plugin_audio_ports_config =
        plugin.ext(CLAP_EXT_AUDIO_PORTS_CONFIG).expect("configs");
    // SAFETY: the instance is live.
    unsafe { ext.select.expect("select")(plugin.raw(), id) }
}

fn layouts_asked(plugin: &Plugin) -> Vec<(u32, f64)> {
    plugin
        .saved()
        .of(tutti_shared_plugin::transcript::Kind::Layout)
        .map(|r| (r.id, r.value))
        .collect()
}

#[test]
fn the_configurations_are_stereo_and_mono_main_ports_and_mono_with_a_second_output() {
    let plugin = triggered(0, 103);
    let ext: &clap_plugin_audio_ports_config =
        plugin.ext(CLAP_EXT_AUDIO_PORTS_CONFIG).expect("configs");
    // SAFETY: the instance is live.
    assert_eq!(unsafe { ext.count.expect("count")(plugin.raw()) }, 3);
    let pair = |channels, kind: &CStr| {
        let port = (channels, kind.to_str().unwrap().to_owned());
        [port.clone(), port]
    };
    assert_eq!(main_ports(&plugin, 0), (10, 1, pair(2, CLAP_PORT_STEREO)));
    assert_eq!(main_ports(&plugin, 1), (12, 2, pair(1, CLAP_PORT_MONO)));
    assert_eq!(main_ports(&plugin, 2), (11, 1, pair(1, CLAP_PORT_MONO)));
    assert_eq!(config_port(&plugin, 12, false, 1), Some(2));
    assert_eq!(config_port(&plugin, 12, false, 2), None);
    for (config, main) in [(10, 2), (11, 1)] {
        assert_eq!(config_port(&plugin, config, true, 0), Some(main));
        assert_eq!(config_port(&plugin, config, false, 0), Some(main));
        // The aux input stays as it is, and there is no other port.
        assert_eq!(config_port(&plugin, config, true, 1), Some(1));
        assert_eq!(config_port(&plugin, config, false, 1), None);
    }
    assert_eq!(config_port(&plugin, 13, true, 0), None);
}

#[test]
fn selecting_a_configuration_changes_the_main_ports_and_is_recorded() {
    let plugin = triggered(0, 103);
    assert_eq!(current_config(&plugin), 10);
    assert!(!select(&plugin, 13));
    assert_eq!(layouts_asked(&plugin), []);
    assert!(select(&plugin, 11));
    assert_eq!(current_config(&plugin), 11);
    let ports: &clap_plugin_audio_ports = plugin.ext(CLAP_EXT_AUDIO_PORTS).expect("audio ports");
    for is_input in [true, false] {
        // SAFETY: a zeroed info is valid to fill.
        let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
        // SAFETY: the instance is live and `info` is writable.
        assert!(unsafe { ports.get.expect("get")(plugin.raw(), 0, is_input, &mut info) });
        assert_eq!(info.channel_count, 1);
    }
    assert_eq!(layouts_asked(&plugin), [(0, 1.0), (65536, 1.0)]);
    // The second output comes with the configuration that has it, and goes with the next one.
    for (config, outputs) in [(12, 2), (11, 1)] {
        assert!(select(&plugin, config));
        assert_eq!(current_config(&plugin), config);
        // SAFETY: the instance is live.
        let count = unsafe { ports.count.expect("count")(plugin.raw(), false) };
        assert_eq!(count, outputs);
    }
}

#[test]
fn the_script_refuses_or_ignores_a_selection() {
    // Bit 14 refuses, bit 15 says yes and keeps what it has.
    for (word, answer) in [(0x4000, false), (0x8000, true)] {
        let plugin = triggered(word, 103);
        assert_eq!(select(&plugin, 11), answer, "{word:#x}");
        assert_eq!(current_config(&plugin), 10, "{word:#x}");
    }
}

#[test]
fn the_configuration_extensions_are_offered_only_when_asked() {
    for (trigger, configs, info) in [
        (0, false, false),
        (103, true, true),
        (104, true, false),
        (105, true, false),
    ] {
        let plugin = triggered(0, trigger);
        assert_eq!(
            plugin
                .ext::<clap_plugin_audio_ports_config>(CLAP_EXT_AUDIO_PORTS_CONFIG)
                .is_some(),
            configs,
            "{trigger}"
        );
        for id in [
            CLAP_EXT_AUDIO_PORTS_CONFIG_INFO,
            CLAP_EXT_AUDIO_PORTS_CONFIG_INFO_COMPAT,
        ] {
            assert_eq!(
                plugin
                    .ext::<clap_plugin_audio_ports_config_info>(id)
                    .is_some(),
                info,
                "{trigger}"
            );
        }
    }
}
