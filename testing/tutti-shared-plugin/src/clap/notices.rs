//! The host's `clap_host` calls a trigger names.

use std::ffi::CStr;

use clap_sys::ext::audio_ports::{
    CLAP_AUDIO_PORTS_RESCAN_CHANNEL_COUNT, CLAP_AUDIO_PORTS_RESCAN_NAMES, CLAP_EXT_AUDIO_PORTS,
    clap_host_audio_ports,
};
use clap_sys::ext::latency::{CLAP_EXT_LATENCY, clap_host_latency};
use clap_sys::ext::note_name::{CLAP_EXT_NOTE_NAME, clap_host_note_name};
use clap_sys::ext::note_ports::{
    CLAP_EXT_NOTE_PORTS, CLAP_NOTE_PORTS_RESCAN_ALL, CLAP_NOTE_PORTS_RESCAN_NAMES,
    clap_host_note_ports,
};
use clap_sys::ext::params::{
    CLAP_EXT_PARAMS, CLAP_PARAM_CLEAR_ALL, CLAP_PARAM_CLEAR_AUTOMATIONS,
    CLAP_PARAM_CLEAR_MODULATIONS, CLAP_PARAM_RESCAN_ALL, CLAP_PARAM_RESCAN_INFO,
    CLAP_PARAM_RESCAN_TEXT, CLAP_PARAM_RESCAN_VALUES, clap_host_params,
};
use clap_sys::ext::remote_controls::{CLAP_EXT_REMOTE_CONTROLS, clap_host_remote_controls};
use clap_sys::ext::state::{CLAP_EXT_STATE, clap_host_state};
use clap_sys::ext::tail::{CLAP_EXT_TAIL, clap_host_tail};
use clap_sys::host::clap_host;

use crate::core::pages::PAGES;
use crate::core::{spec, trigger};

/// Makes the calls `told` names. A call of an extension the host does not offer is not made.
///
/// # Safety
///
/// `host` is the live host the plugin was created with, on a thread the calls of `told` may be made on (or `told` is
/// [`trigger::MISUSE`], which breaks that rule on purpose).
pub(super) unsafe fn tell(host: *const clap_host, told: u8) {
    // SAFETY: the caller's contract.
    let Some(table) = (unsafe { host.as_ref() }) else {
        return;
    };
    let request = |call: Option<unsafe extern "C" fn(*const clap_host)>| {
        if let Some(call) = call {
            // SAFETY: the host's own function with its own pointer.
            unsafe { call(host) };
        }
    };
    // SAFETY: each extension pointer is the host's table of the id asked for, or null; its functions take the host.
    unsafe {
        match told {
            trigger::RESTART => request(table.request_restart),
            trigger::PROCESS => request(table.request_process),
            trigger::CALLBACK | trigger::CALLBACK_AGAIN => request(table.request_callback),
            trigger::LATENCY => {
                if let Some(t) = extension::<clap_host_latency>(host, CLAP_EXT_LATENCY) {
                    request(t.changed);
                }
            }
            trigger::TAIL => {
                if let Some(t) = extension::<clap_host_tail>(host, CLAP_EXT_TAIL) {
                    request(t.changed);
                }
            }
            trigger::DIRTY => {
                if let Some(t) = extension::<clap_host_state>(host, CLAP_EXT_STATE) {
                    request(t.mark_dirty);
                }
            }
            trigger::AUDIO_PORTS => audio_ports(host, CLAP_AUDIO_PORTS_RESCAN_CHANNEL_COUNT),
            trigger::AUDIO_NAMES => audio_ports(host, CLAP_AUDIO_PORTS_RESCAN_NAMES),
            trigger::NOTE_PORTS => note_ports(host, CLAP_NOTE_PORTS_RESCAN_ALL),
            trigger::NOTE_NAMES => note_ports(host, CLAP_NOTE_PORTS_RESCAN_NAMES),
            trigger::PITCH_NAMES => {
                if let Some(t) = extension::<clap_host_note_name>(host, CLAP_EXT_NOTE_NAME) {
                    request(t.changed);
                }
            }
            trigger::CONTROL_PAGES => {
                if let Some(t) =
                    extension::<clap_host_remote_controls>(host, CLAP_EXT_REMOTE_CONTROLS)
                {
                    request(t.changed);
                    for page in &PAGES {
                        if let Some(suggest) = t.suggest_page {
                            suggest(host, page.id);
                        }
                    }
                }
            }
            trigger::FLUSH
            | trigger::EDIT_AT_FLUSH
            | trigger::EDIT_THEN_VALUES
            | trigger::VALUES_AT_FLUSH => {
                if let Some(call) = extension::<clap_host_params>(host, CLAP_EXT_PARAMS)
                    .and_then(|table| table.request_flush)
                {
                    call(host);
                }
            }
            trigger::VALUES => rescan(host, CLAP_PARAM_RESCAN_VALUES),
            trigger::TEXT => rescan(host, CLAP_PARAM_RESCAN_TEXT),
            trigger::INFO => rescan(host, CLAP_PARAM_RESCAN_INFO),
            trigger::ALL_PARAMS => rescan(host, CLAP_PARAM_RESCAN_ALL),
            trigger::EVERYTHING => {
                for each in trigger::EVERY {
                    tell(host, each);
                }
            }
            trigger::PORTS_AND_RESTART => {
                tell(host, trigger::AUDIO_PORTS);
                tell(host, trigger::RESTART);
            }
            trigger::TWICE => {
                for each in [
                    trigger::DIRTY,
                    trigger::VALUES,
                    trigger::DIRTY,
                    trigger::VALUES,
                ] {
                    tell(host, each);
                }
            }
            trigger::CLEAR => {
                for (id, flags) in [
                    (spec::GAIN, CLAP_PARAM_CLEAR_AUTOMATIONS),
                    (spec::MODE, CLAP_PARAM_CLEAR_MODULATIONS),
                    (spec::TONE, CLAP_PARAM_CLEAR_AUTOMATIONS),
                    (spec::TONE, CLAP_PARAM_CLEAR_MODULATIONS),
                    (spec::METER, CLAP_PARAM_CLEAR_ALL),
                    (spec::HIDDEN, 1 << 5),
                    (4000, CLAP_PARAM_CLEAR_ALL),
                    (spec::GAIN, CLAP_PARAM_CLEAR_AUTOMATIONS),
                ] {
                    clear(host, id, flags);
                }
            }
            trigger::CLEAR_MANY | trigger::CLEAR_MORE => {
                let first = if told == trigger::CLEAR_MANY {
                    1000
                } else {
                    1200
                };
                for id in first..first + 200 {
                    clear(host, id, CLAP_PARAM_CLEAR_ALL);
                }
            }
            trigger::MISUSE => {
                let address = host as usize;
                let _ = std::thread::spawn(move || {
                    clear(
                        address as *const clap_host,
                        spec::GAIN,
                        CLAP_PARAM_CLEAR_ALL,
                    )
                })
                .join();
            }
            trigger::FLOOD => {
                for _ in 0..trigger::FLOOD_COMMANDS {
                    clear(host, spec::GAIN, CLAP_PARAM_CLEAR_ALL);
                }
            }
            trigger::AT_ACTIVATION => {
                for each in [
                    trigger::LATENCY,
                    trigger::TAIL,
                    trigger::RESTART,
                    trigger::VALUES,
                    trigger::DIRTY,
                ] {
                    tell(host, each);
                }
            }
            _ => {}
        }
    }
}

/// The host's table of the extension `id`, or `None` when it does not offer it.
///
/// # Safety
///
/// `host` is the live host, and `T` is the table CLAP defines for `id`.
pub(super) unsafe fn extension<'a, T>(host: *const clap_host, id: &CStr) -> Option<&'a T> {
    // SAFETY: the caller's contract.
    unsafe {
        let get = host.as_ref()?.get_extension?;
        get(host, id.as_ptr()).cast::<T>().as_ref()
    }
}

/// # Safety
///
/// `host` is the live host.
unsafe fn audio_ports(host: *const clap_host, flags: u32) {
    // SAFETY: the caller's contract.
    unsafe {
        if let Some(call) = extension::<clap_host_audio_ports>(host, CLAP_EXT_AUDIO_PORTS)
            .and_then(|table| table.rescan)
        {
            call(host, flags);
        }
    }
}

/// # Safety
///
/// `host` is the live host.
unsafe fn note_ports(host: *const clap_host, flags: u32) {
    // SAFETY: the caller's contract.
    unsafe {
        if let Some(call) = extension::<clap_host_note_ports>(host, CLAP_EXT_NOTE_PORTS)
            .and_then(|table| table.rescan)
        {
            call(host, flags);
        }
    }
}

/// # Safety
///
/// `host` is the live host.
unsafe fn rescan(host: *const clap_host, flags: u32) {
    // SAFETY: the caller's contract.
    unsafe {
        if let Some(call) =
            extension::<clap_host_params>(host, CLAP_EXT_PARAMS).and_then(|table| table.rescan)
        {
            call(host, flags);
        }
    }
}

/// `params.clear`.
///
/// # Safety
///
/// `host` is the live host.
unsafe fn clear(host: *const clap_host, id: u32, flags: u32) {
    // SAFETY: the caller's contract.
    unsafe {
        if let Some(call) =
            extension::<clap_host_params>(host, CLAP_EXT_PARAMS).and_then(|table| table.clear)
        {
            call(host, id, flags);
        }
    }
}
