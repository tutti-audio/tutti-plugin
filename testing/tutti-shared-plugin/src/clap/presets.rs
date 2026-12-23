//! The preset discovery factory: one provider, whose presets are inside the plugin and in the folder
//! `<plugin path>.presets`, which a test fills.
//!
//! It declares the file type `tp-preset`, a sound pack `tutti.pack` ("Test pack"), the folder (factory content) and
//! the plugin itself (user content), which holds one preset, "Built In" (key `built-in`).
//!
//! A file of the folder is read line by line:
//!
//! - `preset NAME|KEY|ABI:ID,ABI:ID` starts a preset; an empty name or key is none, and so is an empty list of ids.
//! - `creator TEXT`, `description TEXT`, `feature TEXT`, `soundpack ID` and `flags NUMBER` tell of that preset.
//! - `fail TEXT` reports TEXT as an error and fails the file.
//! - `crash` ends the process, and `hang` never returns.

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::PathBuf;
use std::ptr;
use std::sync::OnceLock;

use clap_sys::factory::preset_discovery::{
    CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT, CLAP_PRESET_DISCOVERY_IS_USER_CONTENT,
    CLAP_PRESET_DISCOVERY_LOCATION_FILE, CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN,
    clap_preset_discovery_factory, clap_preset_discovery_filetype, clap_preset_discovery_indexer,
    clap_preset_discovery_location, clap_preset_discovery_metadata_receiver,
    clap_preset_discovery_provider, clap_preset_discovery_provider_descriptor,
    clap_preset_discovery_soundpack,
};
use clap_sys::universal_plugin_id::clap_universal_plugin_id;
use clap_sys::version::CLAP_VERSION;

const PROVIDER_ID: &CStr = c"tutti.shared.presets";

/// The path of the library, or of its bundle, as `clap_entry.init` was given it.
static PLUGIN_PATH: OnceLock<PathBuf> = OnceLock::new();

/// Keeps what `init` was given.
///
/// # Safety
///
/// `path` is null or a NUL-terminated string.
pub(super) unsafe fn set_plugin_path(path: *const c_char) {
    if !path.is_null() {
        // SAFETY: by the contract.
        let path = unsafe { CStr::from_ptr(path) };
        if let Ok(path) = path.to_str() {
            let _ = PLUGIN_PATH.set(PathBuf::from(path));
        }
    }
}

/// Whether the plugin's file was loaded under this name, without its extension: how a test picks what the plugin has for
/// as long as it lives.
pub(super) fn is_file(name: &str) -> bool {
    PLUGIN_PATH
        .get()
        .and_then(|path| path.file_stem())
        .is_some_and(|stem| stem == name)
}

struct Descriptor(clap_preset_discovery_provider_descriptor);

// SAFETY: the pointers are to string literals, which nothing writes.
unsafe impl Sync for Descriptor {}

static DESCRIPTOR: Descriptor = Descriptor(clap_preset_discovery_provider_descriptor {
    clap_version: CLAP_VERSION,
    id: PROVIDER_ID.as_ptr(),
    name: c"Tutti Shared presets".as_ptr(),
    vendor: c"tutti".as_ptr(),
});

pub(super) static FACTORY: clap_preset_discovery_factory = clap_preset_discovery_factory {
    count: Some(count),
    get_descriptor: Some(descriptor),
    create: Some(create),
};

unsafe extern "C" fn count(_factory: *const clap_preset_discovery_factory) -> u32 {
    1
}

unsafe extern "C" fn descriptor(
    _factory: *const clap_preset_discovery_factory,
    index: u32,
) -> *const clap_preset_discovery_provider_descriptor {
    if index == 0 {
        &raw const DESCRIPTOR.0
    } else {
        ptr::null()
    }
}

/// The provider and the indexer it declares to: the provider is first, so its address is the whole's.
#[repr(C)]
struct Provider {
    provider: clap_preset_discovery_provider,
    indexer: *const clap_preset_discovery_indexer,
}

unsafe extern "C" fn create(
    _factory: *const clap_preset_discovery_factory,
    indexer: *const clap_preset_discovery_indexer,
    id: *const c_char,
) -> *const clap_preset_discovery_provider {
    // SAFETY: the host passes a NUL-terminated provider id.
    if !unsafe { super::is_id(id, PROVIDER_ID) } {
        return ptr::null();
    }
    let provider = Box::new(Provider {
        provider: clap_preset_discovery_provider {
            desc: &raw const DESCRIPTOR.0,
            provider_data: ptr::null_mut(),
            init: Some(init),
            destroy: Some(destroy),
            get_metadata: Some(get_metadata),
            get_extension: Some(get_extension),
        },
        indexer,
    });
    Box::into_raw(provider).cast()
}

unsafe extern "C" fn destroy(provider: *const clap_preset_discovery_provider) {
    // SAFETY: the address `create` returned, destroyed once.
    drop(unsafe { Box::from_raw(provider.cast_mut().cast::<Provider>()) });
}

unsafe extern "C" fn get_extension(
    _provider: *const clap_preset_discovery_provider,
    _id: *const c_char,
) -> *const c_void {
    ptr::null()
}

unsafe extern "C" fn init(provider: *const clap_preset_discovery_provider) -> bool {
    // SAFETY: the address `create` returned, and the indexer the host keeps as long as the provider.
    let indexer = unsafe { (*provider.cast::<Provider>()).indexer };
    // SAFETY: as above.
    let Some(host) = (unsafe { indexer.as_ref() }) else {
        return false;
    };
    let (Some(filetype), Some(location), Some(soundpack)) = (
        host.declare_filetype,
        host.declare_location,
        host.declare_soundpack,
    ) else {
        return false;
    };
    let Some(folder) = PLUGIN_PATH.get().and_then(|path| {
        let mut folder = path.clone().into_os_string();
        folder.push(".presets");
        CString::new(folder.into_string().ok()?).ok()
    }) else {
        return false;
    };
    let kind = clap_preset_discovery_filetype {
        name: c"Test preset".as_ptr(),
        description: ptr::null(),
        file_extension: c"tp-preset".as_ptr(),
    };
    let files = clap_preset_discovery_location {
        flags: CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT,
        name: c"Files".as_ptr(),
        kind: CLAP_PRESET_DISCOVERY_LOCATION_FILE,
        location: folder.as_ptr(),
    };
    let inside = clap_preset_discovery_location {
        flags: CLAP_PRESET_DISCOVERY_IS_USER_CONTENT,
        name: c"Built in".as_ptr(),
        kind: CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN,
        location: ptr::null(),
    };
    let pack = clap_preset_discovery_soundpack {
        flags: CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT,
        id: c"tutti.pack".as_ptr(),
        name: c"Test pack".as_ptr(),
        description: ptr::null(),
        homepage_url: ptr::null(),
        vendor: ptr::null(),
        image_path: ptr::null(),
        release_timestamp: 0,
    };
    // SAFETY: the host's functions with its own pointer, and values that live through each call.
    unsafe {
        filetype(indexer, &raw const kind)
            && location(indexer, &raw const files)
            && location(indexer, &raw const inside)
            && soundpack(indexer, &raw const pack)
    }
}

unsafe extern "C" fn get_metadata(
    _provider: *const clap_preset_discovery_provider,
    kind: u32,
    location: *const c_char,
    receiver: *const clap_preset_discovery_metadata_receiver,
) -> bool {
    // SAFETY: the host's receiver, valid for this call.
    let Some(to) = (unsafe { receiver.as_ref() }) else {
        return false;
    };
    let text = if kind == CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN {
        "preset Built In|built-in|clap:tutti.shared".to_owned()
    } else if location.is_null() {
        return false;
    } else {
        // SAFETY: a NUL-terminated path.
        let path = unsafe { CStr::from_ptr(location) }.to_str();
        let Ok(Ok(text)) = path.map(std::fs::read_to_string) else {
            return false;
        };
        text
    };
    // SAFETY: the receiver and its functions, for the length of this call.
    unsafe { tell(to, receiver, &text) }
}

/// Passes what `text` says to the receiver.
///
/// # Safety
///
/// `to` is what `receiver` points to, in a `get_metadata` call.
unsafe fn tell(
    to: &clap_preset_discovery_metadata_receiver,
    receiver: *const clap_preset_discovery_metadata_receiver,
    text: &str,
) -> bool {
    let c = |text: &str| CString::new(text).unwrap_or_default();
    let or_null = |text: &CString| {
        if text.is_empty() {
            ptr::null()
        } else {
            text.as_ptr()
        }
    };
    for line in text.lines() {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let value = c(rest);
        let one = match word {
            "creator" => to.add_creator,
            "description" => to.set_description,
            "feature" => to.add_feature,
            "soundpack" => to.set_soundpack_id,
            _ => None,
        };
        if let Some(one) = one {
            // SAFETY: by this function's contract.
            unsafe { one(receiver, value.as_ptr()) };
            continue;
        }
        match word {
            "preset" => {
                let mut parts = rest.split('|');
                let name = c(parts.next().unwrap_or_default());
                let key = c(parts.next().unwrap_or_default());
                let Some(begin) = to.begin_preset else {
                    return false;
                };
                // SAFETY: by this function's contract.
                if !unsafe { begin(receiver, or_null(&name), or_null(&key)) } {
                    return true;
                }
                for id in parts.next().unwrap_or_default().split(',') {
                    let Some((abi, id)) = id.split_once(':') else {
                        continue;
                    };
                    let (abi, id) = (c(abi), c(id));
                    let plugin = clap_universal_plugin_id {
                        abi: abi.as_ptr(),
                        id: id.as_ptr(),
                    };
                    if let Some(add) = to.add_plugin_id {
                        // SAFETY: by this function's contract.
                        unsafe { add(receiver, &raw const plugin) };
                    }
                }
            }
            "flags" => {
                if let (Some(set), Ok(flags)) = (to.set_flags, rest.parse()) {
                    // SAFETY: by this function's contract.
                    unsafe { set(receiver, flags) };
                }
            }
            "fail" => {
                if let Some(error) = to.on_error {
                    // SAFETY: by this function's contract.
                    unsafe { error(receiver, 0, value.as_ptr()) };
                }
                return false;
            }
            "crash" => std::process::abort(),
            "hang" => loop {
                std::thread::park();
            },
            _ => {}
        }
    }
    true
}
