//! `clap.remote-controls`: the pages of [`PAGES`].

use clap_sys::ext::remote_controls::{
    CLAP_REMOTE_CONTROLS_COUNT, clap_plugin_remote_controls, clap_remote_controls_page,
};
use clap_sys::id::CLAP_INVALID_ID;
use clap_sys::plugin::clap_plugin;

use super::fill;
use super::plugin::Instance;
use crate::core::pages::PAGES;
use crate::core::trigger;

pub(super) static REMOTE_CONTROLS: clap_plugin_remote_controls = clap_plugin_remote_controls {
    count: Some(count),
    get: Some(get),
};

unsafe extern "C" fn count(_plugin: *const clap_plugin) -> u32 {
    PAGES.len() as u32
}

unsafe extern "C" fn get(
    plugin: *const clap_plugin,
    index: u32,
    out: *mut clap_remote_controls_page,
) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    if unsafe { Instance::of(plugin) }.core.trigger() == trigger::CONTROL_PAGES_UNREADABLE {
        return false;
    }
    // SAFETY: the host passes a writable struct or null.
    let (Some(page), Some(out)) = (PAGES.get(index as usize), unsafe { out.as_mut() }) else {
        return false;
    };
    let mut knobs = [CLAP_INVALID_ID; CLAP_REMOTE_CONTROLS_COUNT];
    for (slot, knob) in knobs.iter_mut().zip(page.knobs) {
        *slot = knob.unwrap_or(CLAP_INVALID_ID);
    }
    fill(&mut out.section_name, page.section);
    fill(&mut out.page_name, page.name);
    out.page_id = page.id;
    out.param_ids = knobs;
    out.is_for_preset = page.is_for_preset;
    true
}
