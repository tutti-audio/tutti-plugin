//! `clap.param-indication`: what the host says is recorded.

use std::ffi::{CStr, c_char};

use clap_sys::color::clap_color;
use clap_sys::ext::param_indication::clap_plugin_param_indication;
use clap_sys::id::clap_id;
use clap_sys::plugin::clap_plugin;

use super::plugin::Instance;
use crate::core::Core;
use crate::transcript::Kind;

pub(super) static PARAM_INDICATION: clap_plugin_param_indication = clap_plugin_param_indication {
    set_mapping: Some(set_mapping),
    set_automation: Some(set_automation),
};

unsafe extern "C" fn set_mapping(
    plugin: *const clap_plugin,
    param: clap_id,
    has_mapping: bool,
    color: *const clap_color,
    label: *const c_char,
    description: *const c_char,
) {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let core = &unsafe { Instance::of(plugin) }.core;
    core.note(Kind::Mapping, param, f64::from(u8::from(has_mapping)));
    for text in [label, description] {
        // SAFETY: the host passes a NUL-terminated string or null.
        let text = (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_bytes());
        core.indication_text(text);
    }
    // SAFETY: the host passes a live colour or null.
    note_color(core, unsafe { color.as_ref() });
}

unsafe extern "C" fn set_automation(
    plugin: *const clap_plugin,
    param: clap_id,
    state: u32,
    color: *const clap_color,
) {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let core = &unsafe { Instance::of(plugin) }.core;
    core.note(Kind::Automation, param, f64::from(state));
    // SAFETY: the host passes a live colour or null.
    note_color(core, unsafe { color.as_ref() });
}

fn note_color(core: &Core, color: Option<&clap_color>) {
    let argb = color.map_or(0, |c| u32::from_be_bytes([c.alpha, c.red, c.green, c.blue]));
    core.note(
        Kind::IndicationColor,
        argb,
        f64::from(u8::from(color.is_some())),
    );
}
