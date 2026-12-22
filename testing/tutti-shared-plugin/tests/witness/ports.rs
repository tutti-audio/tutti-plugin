use clap_sys::ext::audio_ports::{
    CLAP_AUDIO_PORT_IS_MAIN, CLAP_AUDIO_PORT_SUPPORTS_64BITS, CLAP_EXT_AUDIO_PORTS, CLAP_PORT_MONO,
    CLAP_PORT_STEREO, clap_audio_port_info, clap_plugin_audio_ports,
};
use clap_sys::ext::audio_ports_activation::{
    CLAP_EXT_AUDIO_PORTS_ACTIVATION, clap_plugin_audio_ports_activation,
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
fn the_audio_ports_are_main_stereo_in_and_out_and_an_aux_mono_in() {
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
fn switching_a_port_is_recorded_and_a_missing_port_is_refused() {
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
fn every_audio_port_flags_64_bit_audio_unless_the_script_says_the_plugin_does_not_take_it() {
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
fn a_main_port_takes_mono_and_reports_it_and_the_requests_are_recorded() {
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
fn a_script_refuses_ignores_or_removes_the_layout_extension() {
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
