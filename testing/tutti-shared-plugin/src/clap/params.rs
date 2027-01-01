//! `clap.params`: the list the spec declares, the held values, and a flush that applies a host's writes.

use std::ffi::{CStr, c_char, c_void};

use clap_sys::events::{clap_input_events, clap_output_events};
use clap_sys::ext::params::{
    CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_BYPASS, CLAP_PARAM_IS_ENUM, CLAP_PARAM_IS_HIDDEN,
    CLAP_PARAM_IS_MODULATABLE, CLAP_PARAM_IS_PERIODIC, CLAP_PARAM_IS_READONLY,
    CLAP_PARAM_IS_STEPPED, clap_param_info, clap_plugin_params,
};
use clap_sys::plugin::clap_plugin;

use super::fill;
use super::plugin::{Instance, apply_events, emit_edits};
use crate::core::spec::{self, PARAMS};
use crate::core::trigger;
use crate::transcript::Kind;

/// One byte per parameter, in the order the plugin lists them: a parameter's cookie is its byte's address.
static COOKIES: [u8; spec::COUNT] = [0; spec::COUNT];

/// The cookie of the parameter at `index`.
pub(super) fn cookie(index: usize) -> *mut c_void {
    COOKIES.get(index).map_or(std::ptr::null_mut(), |byte| {
        std::ptr::from_ref(byte).cast_mut().cast()
    })
}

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
        (p.modulatable, CLAP_PARAM_IS_MODULATABLE),
    ] {
        if on {
            flags |= flag;
        }
    }
    // SAFETY: the host passes a valid `clap_param_info` to fill.
    let info = unsafe { &mut *info };
    info.id = p.id;
    info.flags = flags;
    info.cookie = cookie(index as usize);
    fill(&mut info.name, p.name);
    fill(&mut info.module, p.group);
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let script = unsafe { Instance::of(plugin) }.core.script();
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let triggered = unsafe { Instance::of(plugin) }.core.trigger();
    if triggered == trigger::EXTRA_FLAGS && p.id == spec::MODE {
        info.flags |= CLAP_PARAM_IS_BYPASS | CLAP_PARAM_IS_ENUM | CLAP_PARAM_IS_PERIODIC;
    }
    if script.manual_gain && p.id == spec::GAIN {
        info.flags &= !CLAP_PARAM_IS_AUTOMATABLE;
    }
    let (min, max, default) = if script.flat_hidden && p.id == spec::HIDDEN {
        (0.5, 0.5, 0.5)
    } else if script.malformed_param && p.id == spec::MODE {
        // A step span of 3.5 is no whole number of steps.
        (p.min, p.max + 0.5, p.default)
    } else {
        (p.min, p.max, p.default)
    };
    info.min_value = min;
    info.max_value = max;
    info.default_value = default;
    true
}

unsafe extern "C" fn get_value(plugin: *const clap_plugin, id: u32, out: *mut f64) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned and a valid `out`.
    let (core, out) = unsafe { (&Instance::of(plugin).core, &mut *out) };
    core.reported_plain(id).inspect(|v| *out = *v).is_some()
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
    plugin: *const clap_plugin,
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
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let wild = id == spec::TONE && unsafe { Instance::of(plugin) }.core.script().wild_tone;
    let parsed = parsed.map(|v| if wild { 40_000.0 } else { v });
    spec::find(id).is_some() && parsed.inspect(|v| *out = *v).is_some()
}

unsafe extern "C" fn flush(
    plugin: *const clap_plugin,
    input: *const clap_input_events,
    out: *const clap_output_events,
) {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let instance = unsafe { Instance::of(plugin) };
    let core = &instance.core;
    // SAFETY: the input list is null or the host's, valid for this call.
    let events = unsafe { input.as_ref() }
        .and_then(|list| {
            list.size.map(|size| {
                // SAFETY: the list's own function with its own pointer.
                unsafe { size(input) }
            })
        })
        .unwrap_or(0);
    core.note(Kind::Flush, events, f64::from(u8::from(!out.is_null())));
    // SAFETY: as above.
    unsafe { apply_events(core, input) };
    // What a flush the plugin asked for hands over: nothing came in with it.
    let trigger = core.trigger();
    let is_asked = matches!(trigger, trigger::EDIT_AT_FLUSH | trigger::EDIT_THEN_VALUES);
    let asked = (events == 0 && is_asked).then_some(trigger);
    // The edit asked for at the track is one value with no gesture, which the plugin has from
    // here as its user's.
    let asked = asked.or_else(|| {
        (events == 0 && core.take_asked_edit()).then(|| {
            core.set_normalized(spec::GAIN, 0.125);
            trigger::EDIT_LONE
        })
    });
    // Only an inactive plugin is flushed with this asked for, and its flush is on the main thread.
    if events == 0 && trigger == trigger::VALUES_AT_FLUSH {
        core.set_normalized(spec::GAIN, 0.25);
        // SAFETY: the host passed at creation is live, and this is its main thread.
        unsafe { super::notices::tell(instance.host, trigger::VALUES) };
    }
    if let Some(told) = core.arrived().or(asked) {
        // SAFETY: the output list is the host's, valid for this call.
        unsafe { emit_edits(out, told) };
    }
}
