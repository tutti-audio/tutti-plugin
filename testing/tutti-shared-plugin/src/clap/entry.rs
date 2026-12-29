//! The CLAP entry and factories: one plugin descriptor, `tutti.shared`, and its preset provider.

use std::ffi::{c_char, c_void};
use std::ptr;

use clap_sys::entry::clap_plugin_entry;
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::host::clap_host;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::version::CLAP_VERSION;

use clap_sys::factory::preset_discovery::CLAP_PRESET_DISCOVERY_FACTORY_ID;

use super::plugin::Instance;
use super::{is_id, presets};

/// A C array of C strings that a `static` may hold: the strings are `'static` literals.
struct Strings<const N: usize>([*const c_char; N]);

// SAFETY: the pointers are to string literals, which nothing writes.
unsafe impl<const N: usize> Sync for Strings<N> {}

/// The descriptor that a `static` may hold: its strings are literals.
struct Descriptor(clap_plugin_descriptor);

// SAFETY: the pointers are to string literals and to `FEATURES`, which nothing writes.
unsafe impl Sync for Descriptor {}

static FEATURES: Strings<2> = Strings([c"audio-effect".as_ptr(), ptr::null()]);

static DESCRIPTOR: Descriptor = Descriptor(clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"tutti.shared".as_ptr(),
    name: c"Tutti Shared".as_ptr(),
    vendor: c"tutti".as_ptr(),
    url: ptr::null(),
    manual_url: ptr::null(),
    support_url: ptr::null(),
    version: c"1.0".as_ptr(),
    description: c"The test plugin of the tutti-plugin host's contract".as_ptr(),
    features: FEATURES.0.as_ptr(),
});

/// What the plugin says of itself in a file named `blank-id`, whose factory lists it as any other does.
static BLANK_ID: Descriptor = Descriptor(clap_plugin_descriptor {
    id: c" ".as_ptr(),
    ..DESCRIPTOR.0
});

/// What the plugin says of itself in a file named `other-id`, whose factory lists it as any other does and
/// creates nothing by this id.
static OTHER_ID: Descriptor = Descriptor(clap_plugin_descriptor {
    id: c"tutti.other".as_ptr(),
    ..DESCRIPTOR.0
});

/// What the plugin says of itself in a file named `blank-maker`: a vendor and a version that are blank.
static BLANK_MAKER: Descriptor = Descriptor(clap_plugin_descriptor {
    vendor: c" ".as_ptr(),
    version: c"".as_ptr(),
    ..DESCRIPTOR.0
});

static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(count),
    get_plugin_descriptor: Some(descriptor),
    create_plugin: Some(create),
};

/// The object a host loads.
#[unsafe(no_mangle)]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(init),
    deinit: Some(deinit),
    get_factory: Some(get_factory),
};

unsafe extern "C" fn init(path: *const c_char) -> bool {
    // SAFETY: the host passes the library's path, NUL-terminated.
    unsafe { presets::set_plugin_path(path) };
    true
}

unsafe extern "C" fn deinit() {}

unsafe extern "C" fn get_factory(id: *const c_char) -> *const c_void {
    // SAFETY: the host passes a NUL-terminated factory id.
    if unsafe { is_id(id, CLAP_PLUGIN_FACTORY_ID) } {
        (&raw const FACTORY).cast()
    // SAFETY: as above.
    } else if unsafe { is_id(id, CLAP_PRESET_DISCOVERY_FACTORY_ID) } {
        (&raw const presets::FACTORY).cast()
    } else {
        ptr::null()
    }
}

unsafe extern "C" fn count(_factory: *const clap_plugin_factory) -> u32 {
    1
}

unsafe extern "C" fn descriptor(
    _factory: *const clap_plugin_factory,
    index: u32,
) -> *const clap_plugin_descriptor {
    if index == 0 {
        &raw const DESCRIPTOR.0
    } else {
        ptr::null()
    }
}

unsafe extern "C" fn create(
    _factory: *const clap_plugin_factory,
    host: *const clap_host,
    id: *const c_char,
) -> *const clap_plugin {
    // SAFETY: the host passes a NUL-terminated plugin id.
    if host.is_null() || !unsafe { is_id(id, c"tutti.shared") } {
        return ptr::null();
    }
    // A factory may list a plugin and not create it.
    if super::presets::is_file("not-created") {
        return ptr::null();
    }
    let descriptor = if super::presets::is_file("blank-id") {
        &BLANK_ID
    } else if super::presets::is_file("other-id") {
        &OTHER_ID
    } else if super::presets::is_file("blank-maker") {
        &BLANK_MAKER
    } else {
        &DESCRIPTOR
    };
    Instance::create(&descriptor.0, host)
}
