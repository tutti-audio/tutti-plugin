//! `clap.audio-ports`, `clap.audio-ports-activation` and `clap.note-ports`.

use std::ffi::c_void;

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
use clap_sys::id::CLAP_INVALID_ID;
use clap_sys::plugin::clap_plugin;

use super::plugin::Instance;
use super::{fill, notices};
use crate::core::cue;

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

pub(super) fn note_ports() -> *const c_void {
    (&raw const NOTES).cast()
}

unsafe extern "C" fn audio_count(_plugin: *const clap_plugin, is_input: bool) -> u32 {
    if is_input { 2 } else { 1 }
}

unsafe extern "C" fn audio_get(
    plugin: *const clap_plugin,
    index: u32,
    is_input: bool,
    info: *mut clap_audio_port_info,
) -> bool {
    // (name, flags, channels): main stereo in and out, then the aux mono input.
    let (name, main) = match (is_input, index) {
        (true, 0) => ("Main in", true),
        (true, 1) => ("Aux in", false),
        (false, 0) => ("Main out", true),
        _ => return false,
    };
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let core = &unsafe { Instance::of(plugin) }.core;
    let channels = if main {
        core.main_channels(is_input)
    } else {
        1
    };
    // SAFETY: the host passes a valid `clap_audio_port_info` to fill.
    let info = unsafe { &mut *info };
    info.id = index + if is_input { 0 } else { 100 };
    fill(&mut info.name, name);
    info.flags = if main { CLAP_AUDIO_PORT_IS_MAIN } else { 0 };
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let script = unsafe { Instance::of(plugin) }.core.script();
    if !(script.no_f64 || script.aux_no_f64 && !main) {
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
    if !main {
        // SAFETY: the host calls with the pointer `create_plugin` returned.
        let script = unsafe { Instance::of(plugin) }.core.script();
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
            } else {
                1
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
    if instance.core.cue() == cue::AT_ACTIVATION {
        // SAFETY: the host passed at creation is live, and a layout is applied on its main thread.
        unsafe { notices::tell(instance.host, cue::AUDIO_PORTS) };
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
    _sample_size: u32,
) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    unsafe { Instance::of(plugin) }
        .core
        .set_port_active(is_input, index, active)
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
