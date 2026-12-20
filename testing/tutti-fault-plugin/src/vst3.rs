//! The VST 3 module.

use std::ffi::{CStr, c_char, c_void};

use tutti_vst3_sys::Steinberg::{
    FIDString, FUnknown, IPluginFactory, IPluginFactory2Trait, IPluginFactory3,
    IPluginFactory3Trait, IPluginFactoryTrait, PClassInfo, PClassInfo2, PClassInfoW, PFactoryInfo,
    kInvalidArgument, kNotImplemented, kResultFalse, kResultOk, tresult,
};
use tutti_vst3_sys::{Class, ComWrapper, kVstAudioEffectClass};

use crate::mode::Mode;

/// The class id of the one class, as sixteen bytes in the order the SDK's `INLINE_UID` lays out on this OS.
const CLASS: [u8; 16] = *b"tutti-fault-0001";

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

fn category() -> &'static str {
    // SAFETY: the generated category constant is a NUL-terminated static string.
    unsafe { CStr::from_ptr(kVstAudioEffectClass) }
        .to_str()
        .unwrap_or("")
}

fn listed(index: i32) -> bool {
    usize::try_from(index).is_ok_and(|index| index < Mode::current().listed())
}

fn tuid() -> tutti_vst3_sys::Steinberg::TUID {
    CLASS.map(|byte| byte as c_char)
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
        Mode::current().listed() as i32
    }

    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        // SAFETY: the host passes a writable `PClassInfo` or null.
        let (true, Some(info)) = (listed(index), unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.cid = tuid();
        info.cardinality = MANY_INSTANCES;
        fill(&mut info.category, category());
        fill(&mut info.name, "Tutti Fault");
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        _cid: FIDString,
        _iid: FIDString,
        obj: *mut *mut c_void,
    ) -> tresult {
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
        let (true, Some(info)) = (listed(index), unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.cid = tuid();
        info.cardinality = MANY_INSTANCES;
        fill(&mut info.category, category());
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
        let (true, Some(info)) = (listed(index), unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.cid = tuid();
        info.cardinality = MANY_INSTANCES;
        fill(&mut info.category, category());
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
