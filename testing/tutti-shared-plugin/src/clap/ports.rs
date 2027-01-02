//! `clap.audio-ports`, `clap.audio-ports-activation` and `clap.note-ports`.

use std::ffi::c_void;

use clap_sys::ext::ambisonic::{
    CLAP_AMBISONIC_NORMALIZATION_SN3D, CLAP_AMBISONIC_ORDERING_ACN, CLAP_PORT_AMBISONIC,
    clap_ambisonic_config, clap_plugin_ambisonic,
};
use clap_sys::ext::audio_ports::{
    CLAP_AUDIO_PORT_IS_MAIN, CLAP_AUDIO_PORT_SUPPORTS_64BITS, CLAP_PORT_MONO, CLAP_PORT_STEREO,
    clap_audio_port_info, clap_plugin_audio_ports,
};
use clap_sys::ext::audio_ports_activation::clap_plugin_audio_ports_activation;
use clap_sys::ext::configurable_audio_ports::{
    clap_audio_port_configuration_request, clap_plugin_configurable_audio_ports,
};
use clap_sys::ext::note_ports::{
    CLAP_NOTE_DIALECT_CLAP, CLAP_NOTE_DIALECT_MIDI, clap_note_port_info, clap_plugin_note_ports,
};
use clap_sys::ext::surround::{
    CLAP_PORT_SURROUND, CLAP_SURROUND_BL, CLAP_SURROUND_BR, CLAP_SURROUND_FC, CLAP_SURROUND_FL,
    CLAP_SURROUND_FR, CLAP_SURROUND_LFE, clap_plugin_surround,
};
use clap_sys::id::CLAP_INVALID_ID;
use clap_sys::plugin::clap_plugin;

use super::plugin::Instance;
use super::{fill, notices};
use crate::core::trigger;

/// The port type of an aux input whose layout no named map holds.
const ODD_TYPE: &std::ffi::CStr = c"tutti.odd";

static AUDIO: clap_plugin_audio_ports = clap_plugin_audio_ports {
    count: Some(audio_count),
    get: Some(audio_get),
};
static ACTIVATION: clap_plugin_audio_ports_activation = clap_plugin_audio_ports_activation {
    can_activate_while_processing: Some(while_processing),
    set_active: Some(set_active),
};
static CONFIGURABLE: clap_plugin_configurable_audio_ports = clap_plugin_configurable_audio_ports {
    can_apply_configuration: Some(can_apply),
    apply_configuration: Some(apply),
};
/// The channel map of the aux input as 5.1: front left and right, centre, LFE, back left and right.
const SURROUND: [u32; 6] = [
    CLAP_SURROUND_FL,
    CLAP_SURROUND_FR,
    CLAP_SURROUND_FC,
    CLAP_SURROUND_LFE,
    CLAP_SURROUND_BL,
    CLAP_SURROUND_BR,
];

static SURROUND_MAP: clap_plugin_surround = clap_plugin_surround {
    is_channel_mask_supported: Some(mask_supported),
    get_channel_map: Some(channel_map),
};
static AMBISONIC: clap_plugin_ambisonic = clap_plugin_ambisonic {
    is_config_supported: Some(config_supported),
    get_config: Some(config),
};
static NOTES: clap_plugin_note_ports = clap_plugin_note_ports {
    count: Some(note_count),
    get: Some(note_get),
};

pub(super) fn audio_ports() -> *const c_void {
    (&raw const AUDIO).cast()
}

pub(super) fn activation() -> *const c_void {
    (&raw const ACTIVATION).cast()
}

pub(super) fn configurable() -> *const c_void {
    (&raw const CONFIGURABLE).cast()
}

pub(super) fn surround() -> *const c_void {
    (&raw const SURROUND_MAP).cast()
}

pub(super) fn ambisonic() -> *const c_void {
    (&raw const AMBISONIC).cast()
}

unsafe extern "C" fn mask_supported(_plugin: *const clap_plugin, mask: u64) -> bool {
    mask == SURROUND
        .iter()
        .fold(0, |mask, &channel| mask | 1 << channel)
}

unsafe extern "C" fn channel_map(
    _plugin: *const clap_plugin,
    is_input: bool,
    index: u32,
    map: *mut u8,
    capacity: u32,
) -> u32 {
    if !(is_input && index == 1) || map.is_null() || (capacity as usize) < SURROUND.len() {
        return 0;
    }
    // SAFETY: the host passes `capacity` bytes, which the check above found enough.
    let map = unsafe { std::slice::from_raw_parts_mut(map, SURROUND.len()) };
    for (slot, channel) in map.iter_mut().zip(SURROUND) {
        *slot = channel as u8;
    }
    SURROUND.len() as u32
}

/// First order, ACN ordering, SN3D scaling.
const AMBIX: clap_ambisonic_config = clap_ambisonic_config {
    ordering: CLAP_AMBISONIC_ORDERING_ACN,
    normalization: CLAP_AMBISONIC_NORMALIZATION_SN3D,
};

unsafe extern "C" fn config_supported(
    _plugin: *const clap_plugin,
    config: *const clap_ambisonic_config,
) -> bool {
    // SAFETY: the host passes a config or null.
    unsafe { config.as_ref() }
        .is_some_and(|c| c.ordering == AMBIX.ordering && c.normalization == AMBIX.normalization)
}

unsafe extern "C" fn config(
    _plugin: *const clap_plugin,
    is_input: bool,
    index: u32,
    out: *mut clap_ambisonic_config,
) -> bool {
    // SAFETY: the host passes a writable config or null.
    let Some(out) = (unsafe { out.as_mut() }).filter(|_| is_input && index == 1) else {
        return false;
    };
    *out = AMBIX;
    true
}

pub(super) fn note_ports() -> *const c_void {
    (&raw const NOTES).cast()
}

unsafe extern "C" fn audio_count(plugin: *const clap_plugin, is_input: bool) -> u32 {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let core = &unsafe { Instance::of(plugin) }.core;
    if is_input {
        2
    } else {
        1 + u32::from(core.second_output())
    }
}

unsafe extern "C" fn audio_get(
    plugin: *const clap_plugin,
    index: u32,
    is_input: bool,
    info: *mut clap_audio_port_info,
) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let instance = unsafe { Instance::of(plugin) };
    // SAFETY: the host passes a valid `clap_audio_port_info` to fill.
    let info = unsafe { &mut *info };
    let shape = Shape {
        main_channels: instance.core.main_channels(is_input),
        second_output: instance.core.second_output(),
    };
    fill_port(instance, index, is_input, shape, info)
}

/// What a configuration changes of the ports of one direction.
#[derive(Clone, Copy)]
pub(super) struct Shape {
    pub(super) main_channels: u32,
    pub(super) second_output: bool,
}

/// Fills `info` with the port at `index` of ports of `shape`; false for a port they do not have.
pub(super) fn fill_port(
    instance: &Instance,
    index: u32,
    is_input: bool,
    shape: Shape,
    info: &mut clap_audio_port_info,
) -> bool {
    // (name, flags, channels): main stereo in and out, the aux mono input, and the second stereo output.
    let (name, main) = match (is_input, index) {
        (true, 0) => ("Main in", true),
        (true, 1) => ("Aux in", false),
        (false, 0) => ("Main out", true),
        (false, 1) if shape.second_output => ("Second out", false),
        _ => return false,
    };
    let core = &instance.core;
    let channels = match (is_input, main) {
        (_, true) => shape.main_channels,
        (true, false) => 1,
        (false, false) => 2,
    };
    info.id = index + if is_input { 0 } else { 100 };
    fill(&mut info.name, name);
    info.flags = if main { CLAP_AUDIO_PORT_IS_MAIN } else { 0 };
    let script = core.script();
    if !(script.no_f64 || script.aux_no_f64 && is_input && !main) {
        info.flags |= CLAP_AUDIO_PORT_SUPPORTS_64BITS;
    }
    info.channel_count = channels;
    info.port_type = if channels == 1 {
        CLAP_PORT_MONO
    } else {
        CLAP_PORT_STEREO
    }
    .as_ptr();
    info.in_place_pair = u32::MAX;
    if is_input && !main {
        if script.odd_aux {
            info.channel_count = 3;
            info.port_type = ODD_TYPE.as_ptr();
        }
        if script.untyped_aux {
            info.port_type = std::ptr::null();
        }
        if script.bad_aux {
            info.id = CLAP_INVALID_ID;
        }
        match core.trigger() {
            trigger::SURROUND_AUX => {
                info.channel_count = SURROUND.len() as u32;
                info.port_type = CLAP_PORT_SURROUND.as_ptr();
            }
            trigger::AMBISONIC_AUX => {
                info.channel_count = 4;
                info.port_type = CLAP_PORT_AMBISONIC.as_ptr();
            }
            _ => {}
        }
    }
    true
}

/// The requests as `(is_input, port, channels)` and the channels each asked port has.
type Asked = (Vec<(bool, u32, u32)>, Vec<u32>);

/// The requests as the core takes them, with the channels each port has, or `None` for a list the host passed badly.
///
/// # Safety
///
/// `requests` points at `count` requests, or `count` is zero.
unsafe fn read(
    plugin: *const clap_plugin,
    requests: *const clap_audio_port_configuration_request,
    count: u32,
) -> Option<Asked> {
    if requests.is_null() && count != 0 {
        return None;
    }
    // SAFETY: valid per the caller.
    let requests = unsafe { std::slice::from_raw_parts(requests, count as usize) };
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let core = &unsafe { Instance::of(plugin) }.core;
    let asked = requests
        .iter()
        .map(|r| (r.is_input, r.port_index, r.channel_count))
        .collect();
    let has = requests
        .iter()
        .map(|r| {
            if r.port_index == 0 {
                core.main_channels(r.is_input)
            } else if r.is_input && core.script().odd_aux {
                3
            } else if r.is_input {
                1
            } else {
                2
            }
        })
        .collect();
    Some((asked, has))
}

unsafe extern "C" fn can_apply(
    plugin: *const clap_plugin,
    requests: *const clap_audio_port_configuration_request,
    count: u32,
) -> bool {
    // SAFETY: the host passes `count` requests.
    let Some((asked, has)) = (unsafe { read(plugin, requests, count) }) else {
        return false;
    };
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let script = unsafe { Instance::of(plugin) }.core.script();
    !script.refuse_layout
        && asked.iter().zip(has).all(|(&(_, port, channels), has)| {
            (port == 0 && (1..=2).contains(&channels)) || channels == has
        })
}

unsafe extern "C" fn apply(
    plugin: *const clap_plugin,
    requests: *const clap_audio_port_configuration_request,
    count: u32,
) -> bool {
    // SAFETY: the host passes `count` requests.
    let Some((asked, has)) = (unsafe { read(plugin, requests, count) }) else {
        return false;
    };
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let instance = unsafe { Instance::of(plugin) };
    let granted = instance.core.request_layout(&asked, &has, true);
    if instance.core.trigger() == trigger::AT_ACTIVATION {
        // SAFETY: the host passed at creation is live, and a layout is applied on its main thread.
        unsafe { notices::tell(instance.host, trigger::AUDIO_PORTS) };
    }
    granted
}

unsafe extern "C" fn while_processing(_plugin: *const clap_plugin) -> bool {
    false
}

unsafe extern "C" fn set_active(
    plugin: *const clap_plugin,
    is_input: bool,
    index: u32,
    active: bool,
    sample_size: u32,
) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let core = &unsafe { Instance::of(plugin) }.core;
    // A picky plugin: one without 64-bit audio takes no switch that names it.
    if sample_size == 64 && core.script().no_f64 {
        return false;
    }
    core.set_port_active(is_input, index, active) && core.trigger() != trigger::REFUSE_PORTS
}

unsafe extern "C" fn note_count(_plugin: *const clap_plugin, _is_input: bool) -> u32 {
    1
}

unsafe extern "C" fn note_get(
    plugin: *const clap_plugin,
    index: u32,
    is_input: bool,
    info: *mut clap_note_port_info,
) -> bool {
    if index != 0 {
        return false;
    }
    // SAFETY: the host passes a valid `clap_note_port_info` to fill.
    let info = unsafe { &mut *info };
    info.id = if is_input { 0 } else { 1 };
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let midi_only = is_input
        && unsafe { Instance::of(plugin) }
            .core
            .script()
            .midi_notes_only;
    (info.supported_dialects, info.preferred_dialect) = if midi_only {
        (CLAP_NOTE_DIALECT_MIDI, CLAP_NOTE_DIALECT_MIDI)
    } else {
        (
            CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI,
            CLAP_NOTE_DIALECT_CLAP,
        )
    };
    fill(
        &mut info.name,
        if is_input { "Notes in" } else { "Notes out" },
    );
    true
}
