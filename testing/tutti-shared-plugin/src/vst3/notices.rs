//! The component handler's calls a trigger names.

use tutti_vst3_sys::ComRef;
use tutti_vst3_sys::Steinberg::Vst::RestartFlags_::{
    kIoChanged, kIoTitlesChanged, kLatencyChanged, kMidiCCAssignmentChanged,
    kParamIDMappingChanged, kParamTitlesChanged, kParamValuesChanged, kPrefetchableSupportChanged,
    kReloadComponent,
};
use tutti_vst3_sys::Steinberg::Vst::{
    IComponentHandler, IComponentHandler2, IComponentHandler2Trait, IComponentHandlerTrait,
    IUnitHandler, IUnitHandler2, IUnitHandler2Trait, IUnitHandlerTrait,
};

use crate::core::trigger::{self, Edit};

/// Makes the handler's calls of the edits `told` names.
///
/// # Safety
///
/// `handler` is null or the host's live component handler, on the main thread.
pub(super) unsafe fn edit(handler: *mut IComponentHandler, told: u8) {
    // SAFETY: null or live per the caller.
    let Some(handler) = (unsafe { ComRef::from_raw(handler) }) else {
        return;
    };
    let second = handler.cast::<IComponentHandler2>();
    for &edit in trigger::edits(told) {
        // SAFETY: `handler` and `second` are live, and the name is a NUL-terminated string.
        unsafe {
            match edit {
                Edit::Begin(id) => {
                    handler.beginEdit(id);
                }
                Edit::Value(id, value) => {
                    handler.performEdit(id, value);
                }
                Edit::End(id) => {
                    handler.endEdit(id);
                }
                Edit::StartGroup => {
                    if let Some(second) = &second {
                        second.startGroupEdit();
                    }
                }
                Edit::FinishGroup => {
                    if let Some(second) = &second {
                        second.finishGroupEdit();
                    }
                }
                Edit::OpenEditor => {
                    if let Some(second) = &second {
                        second.requestOpenEditor(c"editor".as_ptr());
                    }
                }
            }
        }
    }
}

/// Makes the calls `told` names.
///
/// # Safety
///
/// `handler` is null or the host's live component handler, on the main thread.
pub(super) unsafe fn tell(handler: *mut IComponentHandler, told: u8) {
    // SAFETY: null or live per the caller.
    let Some(handler) = (unsafe { ComRef::from_raw(handler) }) else {
        return;
    };
    // SAFETY: `handler` is live.
    let restart = |flags: u32| unsafe {
        handler.restartComponent(flags as i32);
    };
    let second = handler.cast::<IComponentHandler2>();
    let dirty = || {
        if let Some(second) = &second {
            // SAFETY: `second` is live.
            unsafe { second.setDirty(1) };
        }
    };
    let open = || {
        if let Some(second) = &second {
            // SAFETY: `second` is live and the name is a NUL-terminated string.
            unsafe { second.requestOpenEditor(c"editor".as_ptr()) };
        }
    };
    match told {
        trigger::RESTART => restart(kPrefetchableSupportChanged as u32),
        trigger::LATENCY => restart(kLatencyChanged as u32),
        trigger::AUDIO_PORTS | trigger::NOTE_PORTS => restart(kIoChanged as u32),
        trigger::RELOAD => restart(kReloadComponent as u32),
        trigger::PORTS_AND_RESTART => {
            restart(kIoChanged as u32 | kPrefetchableSupportChanged as u32)
        }
        trigger::AUDIO_NAMES | trigger::NOTE_NAMES => restart(kIoTitlesChanged as u32),
        trigger::VALUES => restart(kParamValuesChanged as u32),
        trigger::TEXT | trigger::ALL_PARAMS => restart(kParamTitlesChanged as u32),
        trigger::INFO => restart(kParamIDMappingChanged as u32),
        trigger::REMAP | trigger::REMAP_AT_ACTIVATION => restart(kMidiCCAssignmentChanged as u32),
        trigger::PITCH_NAMES => {
            if let Some(units) = handler.cast::<IUnitHandler>() {
                // SAFETY: `units` is live.
                unsafe { units.notifyProgramListChange(super::controller::DRUMS, -1) };
            }
        }
        trigger::BUS_UNITS => {
            if let Some(units) = handler.cast::<IUnitHandler2>() {
                // SAFETY: `units` is live.
                unsafe { units.notifyUnitByBusChange() };
            }
        }
        trigger::DIRTY => dirty(),
        trigger::EVERYTHING => {
            for each in trigger::EVERY {
                // SAFETY: as this call's.
                unsafe { tell(handler.as_ptr(), each) };
            }
        }
        trigger::TWICE => {
            for _ in 0..2 {
                dirty();
                restart(kParamValuesChanged as u32);
            }
        }
        trigger::MISUSE => {
            if let Some(second) = &second {
                let address = second.as_ptr() as usize;
                let _ = std::thread::spawn(move || {
                    let second = address as *mut IComponentHandler2;
                    // SAFETY: the handler outlives this thread, which is joined below.
                    if let Some(second) = unsafe { ComRef::from_raw(second) } {
                        // SAFETY: `second` is live; the call from this thread is the misuse under test.
                        unsafe { second.setDirty(1) };
                    }
                })
                .join();
            }
        }
        trigger::FLOOD => {
            for _ in 0..trigger::FLOOD_COMMANDS {
                open();
            }
        }
        trigger::AT_ACTIVATION => {
            restart(kLatencyChanged as u32);
            restart(kPrefetchableSupportChanged as u32);
            restart(kParamValuesChanged as u32);
            dirty();
        }
        _ => {}
    }
}
