//! `clap.preset-load`: every preset puts `Gain` at one value, and the plugin tells the host it loaded the location and
//! key it was given. The key `refuse` fails; the key `many` first reports other presets loaded and failed.

use std::ffi::{CStr, c_char};
use std::ptr;

use clap_sys::ext::preset_load::{
    CLAP_EXT_PRESET_LOAD, clap_host_preset_load, clap_plugin_preset_load,
};
use clap_sys::plugin::clap_plugin;

use super::notices;
use super::plugin::Instance;
use crate::core::{spec, trigger};

pub(super) static PRESET_LOAD: clap_plugin_preset_load = clap_plugin_preset_load {
    from_location: Some(from_location),
};

unsafe extern "C" fn from_location(
    plugin: *const clap_plugin,
    kind: u32,
    location: *const c_char,
    key: *const c_char,
) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let instance = unsafe { Instance::of(plugin) };
    let host = instance.host;
    // SAFETY: the host passed at creation is live, and this is its main thread.
    let table = unsafe {
        host.as_ref()
            .and_then(|host| host.get_extension)
            .and_then(|get| {
                get(host, CLAP_EXT_PRESET_LOAD.as_ptr())
                    .cast::<clap_host_preset_load>()
                    .as_ref()
            })
    };
    // SAFETY: the host passes a NUL-terminated key or null.
    let word = (!key.is_null()).then(|| unsafe { CStr::from_ptr(key) }.to_bytes());
    let loaded = |key: *const c_char| {
        if let Some(loaded) = table.and_then(|table| table.loaded) {
            // SAFETY: the host's own function with its own pointer and NUL-terminated strings.
            unsafe { loaded(host, kind, location, key) };
        }
    };
    let failed = |key: *const c_char, os_error: i32, message: *const c_char| {
        if let Some(on_error) = table.and_then(|table| table.on_error) {
            // SAFETY: as above.
            unsafe { on_error(host, kind, location, key, os_error, message) };
        }
    };
    match word {
        Some(b"refuse") => {
            failed(key, 2, c"no such preset".as_ptr());
            return false;
        }
        Some(b"many") => {
            loaded(c"first".as_ptr());
            failed(c"first".as_ptr(), 1, c"first".as_ptr());
            loaded(c"second".as_ptr());
            failed(c"second".as_ptr(), 0, ptr::null());
        }
        _ => {}
    }
    instance.core.set_normalized(spec::GAIN, 0.625);
    // SAFETY: as above.
    unsafe { notices::tell(host, trigger::VALUES) };
    loaded(key);
    true
}
