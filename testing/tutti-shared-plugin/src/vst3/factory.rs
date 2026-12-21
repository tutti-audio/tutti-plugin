//! The factory and the module's exports on each OS.

use std::ffi::{CStr, c_void};

use tutti_vst3_sys::Steinberg::{
    FIDString, FUnknown, IPluginFactory, IPluginFactory2Trait, IPluginFactory3,
    IPluginFactory3Trait, IPluginFactoryTrait, PClassInfo, PClassInfo2, PClassInfoW, PFactoryInfo,
    TUID, kInvalidArgument, kNoInterface, kNotImplemented, kResultFalse, kResultOk, tresult,
};
use tutti_vst3_sys::{
    Class, ComPtr, ComWrapper, Unknown, kVstAudioEffectClass, kVstComponentControllerClass,
};

use super::component::Component;
use super::controller::Controller;
use super::{COMPONENT_CID, CONTROLLER_CID, fill, fill_wide};

const VENDOR: &str = "tutti";

/// `PClassInfo::kManyInstances`, as the class info's `int32` holds it on every OS.
const MANY_INSTANCES: i32 = 0x7FFF_FFFF;

/// `PFactoryInfo::kUnicode`.
const UNICODE: i32 = 1 << 4;

/// What a class lists: the effect class first, then its controller class.
struct Listed {
    cid: [u8; 16],
    category: *const std::ffi::c_char,
    name: &'static str,
    sub_categories: &'static str,
}

const CLASSES: [Listed; 2] = [
    Listed {
        cid: COMPONENT_CID,
        category: kVstAudioEffectClass,
        name: "Tutti Shared",
        sub_categories: "Fx",
    },
    Listed {
        cid: CONTROLLER_CID,
        category: kVstComponentControllerClass,
        name: "Tutti Shared Controller",
        sub_categories: "",
    },
];

fn listed(index: i32) -> Option<&'static Listed> {
    CLASSES.get(usize::try_from(index).ok()?)
}

fn category(class: &Listed) -> &'static str {
    // SAFETY: the generated category constants are NUL-terminated static strings.
    unsafe { CStr::from_ptr(class.category) }
        .to_str()
        .unwrap_or("")
}

fn tuid(cid: [u8; 16]) -> TUID {
    cid.map(|byte| byte as std::ffi::c_char)
}

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory3,);
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        // SAFETY: the host passes a writable `PFactoryInfo` or null.
        let Some(info) = (unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        fill(&mut info.vendor, VENDOR);
        fill(&mut info.url, "");
        fill(&mut info.email, "");
        info.flags = UNICODE;
        kResultOk
    }

    unsafe fn countClasses(&self) -> i32 {
        CLASSES.len() as i32
    }

    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        // SAFETY: the host passes a writable `PClassInfo` or null.
        let (Some(class), Some(info)) = (listed(index), unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.cid = tuid(class.cid);
        info.cardinality = MANY_INSTANCES;
        fill(&mut info.category, category(class));
        fill(&mut info.name, class.name);
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        cid: FIDString,
        iid: FIDString,
        obj: *mut *mut c_void,
    ) -> tresult {
        if obj.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: the host passes a writable pointer slot, checked not null above.
        unsafe { *obj = std::ptr::null_mut() };
        if cid.is_null() || iid.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: the host passes ids of sixteen bytes, checked not null above.
        let (cid, iid) = unsafe { (*cid.cast::<[u8; 16]>(), *iid.cast::<[u8; 16]>()) };
        let unknown: Option<ComPtr<FUnknown>> = if cid == COMPONENT_CID {
            ComWrapper::new(Component::new()).to_com_ptr()
        } else if cid == CONTROLLER_CID {
            ComWrapper::new(Controller::new()).to_com_ptr()
        } else {
            return kResultFalse;
        };
        let Some(unknown) = unknown else {
            return kResultFalse;
        };
        // SAFETY: `unknown` is a live object's `FUnknown`; a found interface carries a reference for the host.
        match unsafe { FUnknown::query_interface(unknown.as_ptr(), &iid) } {
            Some(found) => {
                // SAFETY: the slot is writable, checked above.
                unsafe { *obj = found };
                kResultOk
            }
            None => kNoInterface,
        }
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: i32, info: *mut PClassInfo2) -> tresult {
        // SAFETY: the host passes a writable `PClassInfo2` or null.
        let (Some(class), Some(info)) = (listed(index), unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.cid = tuid(class.cid);
        info.cardinality = MANY_INSTANCES;
        fill(&mut info.category, category(class));
        fill(&mut info.name, class.name);
        info.classFlags = 0;
        fill(&mut info.subCategories, class.sub_categories);
        fill(&mut info.vendor, VENDOR);
        fill(&mut info.version, "1.0.0");
        fill(&mut info.sdkVersion, "VST 3.8.0");
        kResultOk
    }
}

impl IPluginFactory3Trait for Factory {
    unsafe fn getClassInfoUnicode(&self, index: i32, info: *mut PClassInfoW) -> tresult {
        // SAFETY: the host passes a writable `PClassInfoW` or null.
        let (Some(class), Some(info)) = (listed(index), unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.cid = tuid(class.cid);
        info.cardinality = MANY_INSTANCES;
        fill(&mut info.category, category(class));
        fill_wide(&mut info.name, class.name);
        info.classFlags = 0;
        fill(&mut info.subCategories, class.sub_categories);
        fill_wide(&mut info.vendor, VENDOR);
        fill_wide(&mut info.version, "1.0.0");
        fill_wide(&mut info.sdkVersion, "VST 3.8.0");
        kResultOk
    }

    unsafe fn setHostContext(&self, _context: *mut FUnknown) -> tresult {
        kNotImplemented
    }
}

/// The module's factory: one reference, the caller's.
#[unsafe(no_mangle)]
pub extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    ComWrapper::new(Factory)
        .to_com_ptr::<IPluginFactory>()
        .map_or(std::ptr::null_mut(), |factory| factory.into_raw())
}

/// The module entry on Linux: `bool ModuleEntry(void*)`.
#[cfg(all(unix, not(target_os = "macos")))]
#[unsafe(no_mangle)]
pub(crate) extern "C" fn ModuleEntry(_library_handle: *mut c_void) -> bool {
    true
}

/// The module exit on Linux: `bool ModuleExit()`.
#[cfg(all(unix, not(target_os = "macos")))]
#[unsafe(no_mangle)]
pub(crate) extern "C" fn ModuleExit() -> bool {
    true
}

/// The bundle entry on macOS: `bool bundleEntry(CFBundleRef)`.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub(crate) extern "C" fn bundleEntry(_bundle: *mut c_void) -> bool {
    true
}

/// The bundle exit on macOS: `bool bundleExit()`.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub(crate) extern "C" fn bundleExit() -> bool {
    true
}

/// The module entry on Windows: `bool InitDll()`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub(crate) extern "system" fn InitDll() -> bool {
    true
}

/// The module exit on Windows: `bool ExitDll()`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub(crate) extern "system" fn ExitDll() -> bool {
    true
}
