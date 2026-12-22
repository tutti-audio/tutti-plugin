//! `clap.audio-ports`, `clap.audio-ports-activation` and `clap.note-ports`.

use std::ffi::c_void;

use clap_sys::ext::audio_ports::{
    CLAP_AUDIO_PORT_IS_MAIN, CLAP_AUDIO_PORT_SUPPORTS_64BITS, CLAP_PORT_MONO, CLAP_PORT_STEREO,
    clap_audio_port_info, clap_plugin_audio_ports,
};
use clap_sys::ext::audio_ports_activation::clap_plugin_audio_ports_activation;
use clap_sys::ext::note_ports::{
    CLAP_NOTE_DIALECT_CLAP, CLAP_NOTE_DIALECT_MIDI, clap_note_port_info, clap_plugin_note_ports,
};
use clap_sys::id::CLAP_INVALID_ID;
use clap_sys::plugin::clap_plugin;

use super::fill;
use super::plugin::Instance;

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
    let (name, main, channels) = match (is_input, index) {
        (true, 0) => ("Main in", true, 2),
        (true, 1) => ("Aux in", false, 1),
        (false, 0) => ("Main out", true, 2),
        _ => return false,
    };
    // SAFETY: the host passes a valid `clap_audio_port_info` to fill.
    let info = unsafe { &mut *info };
    info.id = index + if is_input { 0 } else { 100 };
    fill(&mut info.name, name);
    info.flags = if main { CLAP_AUDIO_PORT_IS_MAIN } else { 0 };
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    if !unsafe { Instance::of(plugin) }.core.script().no_f64 {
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
    _plugin: *const clap_plugin,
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
    info.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
    info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
    fill(
        &mut info.name,
        if is_input { "Notes in" } else { "Notes out" },
    );
    true
}
