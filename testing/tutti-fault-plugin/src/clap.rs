//! The CLAP entry.

use std::ffi::{CStr, c_char, c_void};
use std::ptr;

use clap_sys::entry::clap_plugin_entry;
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::host::clap_host;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::version::CLAP_VERSION;

use crate::mode::Mode;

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
    id: c"tutti.fault".as_ptr(),
    name: c"Tutti Fault".as_ptr(),
    vendor: c"tutti".as_ptr(),
    url: ptr::null(),
    manual_url: ptr::null(),
    support_url: ptr::null(),
    version: c"1.0".as_ptr(),
    description: ptr::null(),
    features: FEATURES.0.as_ptr(),
});

static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(count),
    get_plugin_descriptor: Some(descriptor),
    create_plugin: Some(create),
};

/// The object a host loads.
#[unsafe(no_mangle)]
pub(crate) static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(init),
    deinit: Some(deinit),
    get_factory: Some(get_factory),
};

unsafe extern "C" fn init(_path: *const c_char) -> bool {
    Mode::current().enter()
}

unsafe extern "C" fn deinit() {
    Mode::current().exit();
}

unsafe extern "C" fn get_factory(id: *const c_char) -> *const c_void {
    // SAFETY: the host passes a NUL-terminated factory id.
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_PLUGIN_FACTORY_ID {
        (&raw const FACTORY).cast()
    } else {
        ptr::null()
    }
}

unsafe extern "C" fn count(_factory: *const clap_plugin_factory) -> u32 {
    Mode::current().listed() as u32
}

unsafe extern "C" fn descriptor(
    _factory: *const clap_plugin_factory,
    index: u32,
) -> *const clap_plugin_descriptor {
    if (index as usize) < Mode::current().listed() {
        &raw const DESCRIPTOR.0
    } else {
        ptr::null()
    }
}

unsafe extern "C" fn create(
    _factory: *const clap_plugin_factory,
    _host: *const clap_host,
    _id: *const c_char,
) -> *const clap_plugin {
    match Mode::current() {
        Mode::SegfaultInProcess | Mode::WaitInProcess(_) | Mode::WorkgroupInProcess => {
            crate::process::instance(&DESCRIPTOR.0)
        }
        _ => ptr::null(),
    }
}
