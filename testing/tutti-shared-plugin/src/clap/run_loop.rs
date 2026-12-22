//! `clap.timer-support` and `clap.posix-fd-support`: what a trigger registers with the host, and a record of each
//! callback.

use std::ffi::{CStr, c_void};

use clap_sys::ext::posix_fd_support::{
    CLAP_EXT_POSIX_FD_SUPPORT, CLAP_POSIX_FD_ERROR, CLAP_POSIX_FD_READ, CLAP_POSIX_FD_WRITE,
    clap_host_posix_fd_support, clap_plugin_posix_fd_support, clap_posix_fd_flags,
};
use clap_sys::ext::timer_support::{
    CLAP_EXT_TIMER_SUPPORT, clap_host_timer_support, clap_plugin_timer_support,
};
use clap_sys::host::clap_host;
use clap_sys::id::clap_id;
use clap_sys::plugin::clap_plugin;

use super::notices;
use super::plugin::Instance;
use crate::core::run_loop::{FIRST_FD, PERIODS, SECOND_FD, Step};
use crate::core::{Core, trigger};
use crate::transcript::Kind;

static TIMERS: clap_plugin_timer_support = clap_plugin_timer_support {
    on_timer: Some(on_timer),
};

static DESCRIPTORS: clap_plugin_posix_fd_support =
    clap_plugin_posix_fd_support { on_fd: Some(on_fd) };

pub(super) fn timers() -> *const c_void {
    (&raw const TIMERS).cast()
}

pub(super) fn fds() -> *const c_void {
    (&raw const DESCRIPTORS).cast()
}

unsafe extern "C" fn on_timer(plugin: *const clap_plugin, id: clap_id) {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let instance = unsafe { Instance::of(plugin) };
    let core = &instance.core;
    let slot = core
        .timer_slot(id)
        .and_then(|slot| u32::try_from(slot).ok());
    core.note(Kind::TimerCalled, slot.unwrap_or(u32::MAX), 0.0);
    let Some(slot) = slot else {
        return;
    };
    // SAFETY: the host passed at creation is live, and `on_timer` runs on its main thread, for every call below.
    unsafe {
        match core.timer_step(slot) {
            Step::Nothing => {}
            Step::UnregisterOther => unregister_timer(core, instance.host, 1),
            Step::Unregister => unregister_timer(core, instance.host, slot as usize),
            Step::Done => {
                unregister_timer(core, instance.host, slot as usize);
                notices::tell(instance.host, trigger::DIRTY);
            }
        }
    }
}

unsafe extern "C" fn on_fd(plugin: *const clap_plugin, fd: i32, flags: clap_posix_fd_flags) {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let instance = unsafe { Instance::of(plugin) };
    let (record, step) = instance.core.fd_step();
    if record {
        instance
            .core
            .note(Kind::FdCalled, fd.cast_unsigned(), f64::from(flags));
    }
    if step == Step::Done {
        // SAFETY: the host passed at creation is live, and `on_fd` runs on its main thread.
        unsafe {
            let table =
                extension::<clap_host_posix_fd_support>(instance.host, CLAP_EXT_POSIX_FD_SUPPORT);
            if let Some(unregister) = table.and_then(|table| table.unregister_fd) {
                unregister(instance.host, fd);
            }
            notices::tell(instance.host, trigger::DIRTY);
        }
    }
}

/// The host's table of the extension `id`, or `None` when it does not offer it.
///
/// # Safety
///
/// `host` is the live host, and `T` is the table CLAP defines for `id`.
unsafe fn extension<'a, T>(host: *const clap_host, id: &CStr) -> Option<&'a T> {
    // SAFETY: the caller's contract.
    unsafe {
        let get = host.as_ref()?.get_extension?;
        get(host, id.as_ptr()).cast::<T>().as_ref()
    }
}

/// Registers the timer of `slot`, of `period` milliseconds, unless the slot has one.
///
/// # Safety
///
/// `host` is the live host, on its main thread.
unsafe fn register_timer(core: &Core, host: *const clap_host, slot: usize, period: u32) {
    // SAFETY: the caller's contract.
    let table = unsafe { extension::<clap_host_timer_support>(host, CLAP_EXT_TIMER_SUPPORT) };
    let Some(register) = table.and_then(|table| table.register_timer) else {
        return;
    };
    if core.timer(slot).is_some() {
        return;
    }
    let mut id = 0;
    // SAFETY: the host's own function with its own pointer and a writable id.
    if unsafe { register(host, period, &mut id) } {
        core.set_timer(slot, Some(id));
    }
}

/// # Safety
///
/// As [`register_timer`].
unsafe fn unregister_timer(core: &Core, host: *const clap_host, slot: usize) {
    // SAFETY: the caller's contract.
    let table = unsafe { extension::<clap_host_timer_support>(host, CLAP_EXT_TIMER_SUPPORT) };
    let (Some(unregister), Some(id)) = (
        table.and_then(|table| table.unregister_timer),
        core.timer(slot),
    ) else {
        return;
    };
    // SAFETY: the host's own function with its own pointer.
    if unsafe { unregister(host, id) } {
        core.set_timer(slot, None);
    }
}

/// Makes the registrations the trigger `told` names. A host without the extension is not asked.
///
/// # Safety
///
/// `host` is the live host the plugin was created with, on its main thread.
pub(super) unsafe fn ask(core: &Core, host: *const clap_host, told: u8) {
    // SAFETY: the caller's contract.
    let table = unsafe { extension::<clap_host_posix_fd_support>(host, CLAP_EXT_POSIX_FD_SUPPORT) };
    // SAFETY: the caller's contract, for every call below.
    unsafe {
        match told {
            trigger::TIMER => register_timer(core, host, 0, PERIODS[0]),
            trigger::SECOND_TIMER => register_timer(core, host, 1, PERIODS[1]),
            trigger::TIMER_KILLER => {
                register_timer(core, host, 0, PERIODS[0]);
                register_timer(core, host, 1, PERIODS[0]);
            }
            trigger::TIMERS_OFF => {
                unregister_timer(core, host, 0);
                unregister_timer(core, host, 1);
            }
            trigger::FDS => {
                if let Some(register) = table.and_then(|table| table.register_fd) {
                    register(host, FIRST_FD, CLAP_POSIX_FD_READ);
                    register(host, SECOND_FD, CLAP_POSIX_FD_WRITE | CLAP_POSIX_FD_ERROR);
                }
            }
            trigger::TIMER_DIRTY => {
                core.start_run_loop();
                register_timer(core, host, 0, PERIODS[0]);
            }
            trigger::FD_LATER | trigger::FD_STUCK => {
                core.start_run_loop();
                let (Some(register), Some(fd)) =
                    (table.and_then(|table| table.register_fd), core.open_pipe())
                else {
                    return;
                };
                if told == trigger::FD_LATER {
                    register_timer(core, host, 0, PERIODS[0]);
                } else {
                    core.stick_pipe();
                }
                register(host, fd, CLAP_POSIX_FD_READ);
            }
            trigger::FDS_OFF => {
                if let Some(unregister) = table.and_then(|table| table.unregister_fd) {
                    unregister(host, FIRST_FD);
                    unregister(host, SECOND_FD);
                }
            }
            _ => {}
        }
    }
}
