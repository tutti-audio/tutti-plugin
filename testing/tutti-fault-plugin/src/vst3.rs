//! The VST 3 module.

use std::ffi::{CStr, c_char, c_void};

use tutti_vst3_sys::Steinberg::{
    FIDString, FUnknown, IPluginFactory, IPluginFactory2Trait, IPluginFactory3,
    IPluginFactory3Trait, IPluginFactoryTrait, PClassInfo, PClassInfo2, PClassInfoW, PFactoryInfo,
    kInvalidArgument, kNotImplemented, kResultFalse, kResultOk, tresult,
};
use tutti_vst3_sys::{Class, ComWrapper, kPluginCompatibilityClass, kVstAudioEffectClass};

use crate::mode::Mode;

/// The class id of the one class, as sixteen bytes in the order the SDK's `INLINE_UID` lays out on this OS.
const CLASS: [u8; 16] = *b"tutti-fault-0001";

/// The class id of the class that says what the plugin replaces.
const COMPAT_CLASS: [u8; 16] = *b"tutti-fault-0002";

const VENDOR: &str = "tutti";

/// `PClassInfo::kManyInstances`, as the class info's `int32` holds it on every OS.
const MANY_INSTANCES: i32 = 0x7FFF_FFFF;

/// `PFactoryInfo::kUnicode`.
const UNICODE: i32 = 1 << 4;

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory3,);
}

/// Writes `text` and a terminator to `dst`, cut at its capacity.
fn fill(dst: &mut [c_char], text: &str) {
    dst.fill(0);
    let room = dst.len().saturating_sub(1);
    for (dst, byte) in dst.iter_mut().zip(text.bytes().take(room)) {
        *dst = byte as c_char;
    }
}

/// Writes `text` as UTF-16 and a terminator to `dst`, cut at its capacity.
fn fill_wide(dst: &mut [u16], text: &str) {
    dst.fill(0);
    let room = dst.len().saturating_sub(1);
    for (dst, unit) in dst.iter_mut().zip(text.encode_utf16().take(room)) {
        *dst = unit;
    }
}

/// The id and category of the class at `index`: the plugins, and then the one that says what they replace.
fn class_at(index: i32) -> Option<([u8; 16], &'static str)> {
    let index = usize::try_from(index).ok()?;
    let mode = Mode::current();
    let (id, category) = if index < mode.listed() {
        (CLASS, kVstAudioEffectClass)
    } else if index == mode.listed() && mode.lists_compat() {
        (COMPAT_CLASS, kPluginCompatibilityClass)
    } else {
        return None;
    };
    // SAFETY: the generated category constants are NUL-terminated static strings.
    let category = unsafe { CStr::from_ptr(category) };
    Some((id, category.to_str().unwrap_or("")))
}

fn tuid(id: [u8; 16]) -> tutti_vst3_sys::Steinberg::TUID {
    id.map(|byte| byte as c_char)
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
        (Mode::current().listed() + usize::from(Mode::current().lists_compat())) as i32
    }

    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        // SAFETY: the host passes a writable `PClassInfo` or null.
        let (Some((id, category)), Some(info)) = (class_at(index), unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.cid = tuid(id);
        info.cardinality = MANY_INSTANCES;
        fill(&mut info.category, category);
        fill(&mut info.name, "Tutti Fault");
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        cid: FIDString,
        _iid: FIDString,
        obj: *mut *mut c_void,
    ) -> tresult {
        // SAFETY: the host passes the sixteen bytes of a class id.
        if unsafe { cid.cast::<[u8; 16]>().read_unaligned() } == COMPAT_CLASS {
            Mode::current().make_compat();
        }
        if !obj.is_null() {
            // SAFETY: the host passes a writable pointer slot or null.
            unsafe { *obj = std::ptr::null_mut() };
        }
        kResultFalse
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: i32, info: *mut PClassInfo2) -> tresult {
        // SAFETY: the host passes a writable `PClassInfo2` or null.
        let (Some((id, category)), Some(info)) = (class_at(index), unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.cid = tuid(id);
        info.cardinality = MANY_INSTANCES;
        fill(&mut info.category, category);
        fill(&mut info.name, "Tutti Fault");
        info.classFlags = 0;
        fill(&mut info.subCategories, "Fx");
        fill(&mut info.vendor, VENDOR);
        fill(&mut info.version, "1.0.0");
        fill(&mut info.sdkVersion, "VST 3.8.0");
        kResultOk
    }
}

impl IPluginFactory3Trait for Factory {
    unsafe fn getClassInfoUnicode(&self, index: i32, info: *mut PClassInfoW) -> tresult {
        // SAFETY: the host passes a writable `PClassInfoW` or null.
        let (Some((id, category)), Some(info)) = (class_at(index), unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.cid = tuid(id);
        info.cardinality = MANY_INSTANCES;
        fill(&mut info.category, category);
        fill_wide(&mut info.name, "Tutti Fault");
        info.classFlags = 0;
        fill(&mut info.subCategories, "Fx");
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
pub(crate) extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    ComWrapper::new(Factory)
        .to_com_ptr::<IPluginFactory>()
        .map_or(std::ptr::null_mut(), |factory| factory.into_raw())
}

/// The module entry on Linux: `bool ModuleEntry(void*)`.
#[cfg(all(unix, not(target_os = "macos")))]
#[unsafe(no_mangle)]
pub(crate) extern "C" fn ModuleEntry(_library_handle: *mut c_void) -> bool {
    Mode::current().enter()
}

/// The module exit on Linux: `bool ModuleExit()`.
#[cfg(all(unix, not(target_os = "macos")))]
#[unsafe(no_mangle)]
pub(crate) extern "C" fn ModuleExit() -> bool {
    Mode::current().exit();
    true
}

/// The bundle entry on macOS: `bool bundleEntry(CFBundleRef)`.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub(crate) extern "C" fn bundleEntry(_bundle: *mut c_void) -> bool {
    Mode::current().enter()
}

/// The bundle exit on macOS: `bool bundleExit()`.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub(crate) extern "C" fn bundleExit() -> bool {
    Mode::current().exit();
    true
}

/// The module entry on Windows: `bool InitDll()`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub(crate) extern "system" fn InitDll() -> bool {
    Mode::current().enter()
}

/// The module exit on Windows: `bool ExitDll()`.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub(crate) extern "system" fn ExitDll() -> bool {
    Mode::current().exit();
    true
}
