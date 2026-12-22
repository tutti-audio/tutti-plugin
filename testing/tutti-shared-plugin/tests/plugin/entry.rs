use std::ffi::{CStr, c_char};

use clap_sys::plugin_features::CLAP_PLUGIN_FEATURE_AUDIO_EFFECT;

use crate::host::{self, ID};

#[test]
fn the_factory_lists_one_descriptor_tutti_shared() {
    let factory = host::factory();
    // SAFETY: the factory's own table, called with its own factory pointer.
    unsafe {
        assert_eq!(factory.get_plugin_count.expect("count")(factory), 1);
        let desc = &*factory.get_plugin_descriptor.expect("descriptor")(factory, 0);
        assert_eq!(CStr::from_ptr(desc.id), ID);
        assert_eq!(
            CStr::from_ptr(*desc.features),
            CLAP_PLUGIN_FEATURE_AUDIO_EFFECT
        );
        assert!(factory.get_plugin_descriptor.expect("descriptor")(factory, 1).is_null());
    }
}

#[test]
fn an_unknown_plugin_id_creates_nothing() {
    let factory = host::factory();
    let host = host::host();
    // SAFETY: valid factory, host and NUL-terminated ids.
    let created =
        unsafe { factory.create_plugin.expect("create")(factory, &host, c"tutti.other".as_ptr()) };
    assert!(created.is_null());
}

#[test]
fn an_unknown_factory_id_answers_null() {
    let entry = &tutti_shared_plugin::clap_entry;
    // SAFETY: a NUL-terminated id.
    let factory =
        unsafe { entry.get_factory.expect("get_factory")(c"clap.not-a-factory".as_ptr()) };
    assert!(factory.is_null());
}

#[test]
fn an_unknown_extension_answers_null() {
    let plugin = host::Plugin::new();
    assert!(plugin.ext::<c_char>(c"clap.not-an-extension").is_none());
}
