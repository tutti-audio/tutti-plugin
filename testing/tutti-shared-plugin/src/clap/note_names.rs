//! `clap.note-name`: a name of a key on every port and channel, one of a key on one channel of the first port, and one
//! of every note.

use clap_sys::ext::note_name::{clap_note_name, clap_plugin_note_name};
use clap_sys::plugin::clap_plugin;

use super::fill;
use super::plugin::Instance;
use crate::core::names;

pub(super) static NOTE_NAME: clap_plugin_note_name = clap_plugin_note_name {
    count: Some(count),
    get: Some(get),
};

unsafe extern "C" fn count(_plugin: *const clap_plugin) -> u32 {
    3
}

unsafe extern "C" fn get(plugin: *const clap_plugin, index: u32, out: *mut clap_note_name) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let trigger = unsafe { Instance::of(plugin) }.core.trigger();
    let (name, port, channel, key) = match index {
        0 => (names::kick(trigger), -1, -1, names::KICK),
        1 => ("Snare", 0, 9, names::SNARE),
        2 => ("Any", -1, -1, -1),
        _ => return false,
    };
    // SAFETY: the host passes a writable struct or null.
    let Some(out) = (unsafe { out.as_mut() }) else {
        return false;
    };
    fill(&mut out.name, name);
    out.port = port;
    out.channel = channel;
    out.key = key;
    true
}
