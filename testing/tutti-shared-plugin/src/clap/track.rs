//! `clap.track-info`: when the host says the track changed, and when the plugin is activated, the plugin reads it and
//! records what it read.

use super::notices;
use crate::core::spec::GAIN;
use crate::core::trigger;
use std::ffi::CStr;

use crate::core::gate;
use clap_sys::ext::track_info::{
    CLAP_EXT_TRACK_INFO, clap_host_track_info, clap_plugin_track_info, clap_track_info,
};
use clap_sys::plugin::clap_plugin;

use super::plugin::Instance;
use crate::transcript::Kind;

pub(super) static TRACK_INFO: clap_plugin_track_info = clap_plugin_track_info {
    changed: Some(changed),
};

unsafe extern "C" fn changed(plugin: *const clap_plugin) {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let instance = unsafe { Instance::of(plugin) };
    read(instance, true);
    if matches!(
        instance.core.trigger(),
        trigger::VALUES_AT_TRACK | trigger::EDIT_THEN_VALUES
    ) {
        instance.core.set_normalized(GAIN, 0.25);
        // SAFETY: the host passed at creation is live, and this is its main thread.
        unsafe { notices::tell(instance.host, trigger::VALUES) };
    }
    if instance.core.trigger() == trigger::OWN_GAIN {
        instance.core.set_normalized(GAIN, trigger::OWN_GAIN_AT);
    }
    if matches!(
        instance.core.trigger(),
        trigger::STALE_GAIN | trigger::OWN_GAIN
    ) {
        // SAFETY: the host passed at creation is live, and this is its main thread.
        unsafe { notices::tell(instance.host, trigger::VALUES) };
    }
    if instance.core.trigger() == trigger::VALUES_AT_FLUSH {
        // SAFETY: as above.
        unsafe { notices::tell(instance.host, trigger::FLUSH) };
    }
    if instance.core.trigger() == trigger::EDIT_AT_TRACK {
        instance.core.ask_edit();
        // SAFETY: as above.
        unsafe { notices::tell(instance.host, trigger::FLUSH) };
    }
}

/// Asks the host for the track and records what it answers. With `every_answer`, that there is none is recorded too.
pub(super) fn read(instance: &Instance, every_answer: bool) {
    let host = instance.host;
    // SAFETY: the host passed at creation is live, and this is its main thread.
    let table = unsafe {
        host.as_ref()
            .and_then(|host| host.get_extension)
            .and_then(|get| {
                get(host, CLAP_EXT_TRACK_INFO.as_ptr())
                    .cast::<clap_host_track_info>()
                    .as_ref()
            })
    };
    let Some(get) = table.and_then(|table| table.get) else {
        if every_answer {
            instance.core.note(Kind::Track, 0, -1.0);
        }
        return;
    };
    // SAFETY: a struct of integers, floats and a pointer, all of which may be zero.
    let mut info: clap_track_info = unsafe { std::mem::zeroed() };
    // SAFETY: the host's own function with its own pointer and a writable struct.
    if !unsafe { get(host, &mut info) } {
        if every_answer {
            instance.core.note(Kind::Track, 0, 0.0);
        }
        return;
    }
    // SAFETY: `name` is an array the host filled, read no further than its size.
    let bytes =
        unsafe { std::slice::from_raw_parts(info.name.as_ptr().cast::<u8>(), info.name.len()) };
    let name = CStr::from_bytes_until_nul(bytes).map_or(&[][..], CStr::to_bytes);
    let color = info.color;
    instance.core.track(
        info.flags as u32,
        name,
        u32::from_be_bytes([color.alpha, color.red, color.green, color.blue]),
        f64::from(info.audio_channel_count),
    );
    gate::at("track");
}
