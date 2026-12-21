//! `clap.params`: the list the spec declares, the held values, and a flush that applies a host's writes.

use std::ffi::{CStr, c_char, c_void};

use clap_sys::events::{clap_input_events, clap_output_events};
use clap_sys::ext::params::{
    CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_HIDDEN, CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED,
    clap_param_info, clap_plugin_params,
};
use clap_sys::plugin::clap_plugin;

use super::fill;
use super::plugin::{Instance, apply_params};
use crate::core::spec::{self, PARAMS};

static TABLE: clap_plugin_params = clap_plugin_params {
    count: Some(count),
    get_info: Some(get_info),
    get_value: Some(get_value),
    value_to_text: Some(value_to_text),
    text_to_value: Some(text_to_value),
    flush: Some(flush),
};

pub(super) fn table() -> *const c_void {
    (&raw const TABLE).cast()
}

unsafe extern "C" fn count(_plugin: *const clap_plugin) -> u32 {
    PARAMS.len() as u32
}

unsafe extern "C" fn get_info(
    plugin: *const clap_plugin,
    index: u32,
    info: *mut clap_param_info,
) -> bool {
    let Some(p) = PARAMS.get(index as usize) else {
        return false;
    };
    let mut flags = 0;
    for (on, flag) in [
        (p.stepped, CLAP_PARAM_IS_STEPPED),
        (p.hidden, CLAP_PARAM_IS_HIDDEN),
        (p.read_only, CLAP_PARAM_IS_READONLY),
        (p.automatable, CLAP_PARAM_IS_AUTOMATABLE),
    ] {
        if on {
            flags |= flag;
        }
    }
    // SAFETY: the host passes a valid `clap_param_info` to fill.
    let info = unsafe { &mut *info };
    info.id = p.id;
    info.flags = flags;
    info.cookie = std::ptr::null_mut();
    fill(&mut info.name, p.name);
    fill(&mut info.module, p.group);
    info.min_value = p.min;
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let malformed = unsafe { Instance::of(plugin) }
        .core
        .script()
        .malformed_param;
    // A step span of 3.5 is no whole number of steps.
    info.max_value = if malformed && p.id == spec::MODE {
        p.max + 0.5
    } else {
        p.max
    };
    info.default_value = p.default;
    true
}

unsafe extern "C" fn get_value(plugin: *const clap_plugin, id: u32, out: *mut f64) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned and a valid `out`.
    let (core, out) = unsafe { (&Instance::of(plugin).core, &mut *out) };
    core.plain(id).inspect(|v| *out = *v).is_some()
}

unsafe extern "C" fn value_to_text(
    _plugin: *const clap_plugin,
    id: u32,
    value: f64,
    out: *mut c_char,
    capacity: u32,
) -> bool {
    if spec::find(id).is_none() || capacity == 0 {
        return false;
    }
    // SAFETY: the host passes a buffer of `capacity` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(out, capacity as usize) };
    let text = format!("{value:.3}");
    for (slot, byte) in out
        .iter_mut()
        .zip(text.bytes().chain([0]))
        .take(capacity as usize)
    {
        *slot = byte as c_char;
    }
    out[capacity as usize - 1] = 0;
    true
}

unsafe extern "C" fn text_to_value(
    _plugin: *const clap_plugin,
    id: u32,
    text: *const c_char,
    out: *mut f64,
) -> bool {
    // SAFETY: the host passes a NUL-terminated string and a valid `out`.
    let (text, out) = unsafe { (CStr::from_ptr(text), &mut *out) };
    let parsed = text
        .to_str()
        .ok()
        .and_then(|t| t.trim().parse::<f64>().ok());
    spec::find(id).is_some() && parsed.inspect(|v| *out = *v).is_some()
}

unsafe extern "C" fn flush(
    plugin: *const clap_plugin,
    input: *const clap_input_events,
    _out: *const clap_output_events,
) {
    // SAFETY: the host calls with the pointer `create_plugin` returned and its own event lists.
    unsafe { apply_params(&Instance::of(plugin).core, input) };
}
