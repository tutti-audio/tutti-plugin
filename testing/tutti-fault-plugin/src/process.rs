//! The instance of the modes about `process`: one mono output, one note output, no parameters.

use std::ffi::{CStr, c_char, c_void};
use std::ptr;

use clap_sys::events::{
    CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_NOTE_ON, clap_event_header, clap_event_note,
};
use clap_sys::ext::audio_ports::{
    CLAP_AUDIO_PORT_IS_MAIN, CLAP_EXT_AUDIO_PORTS, CLAP_PORT_MONO, clap_audio_port_info,
    clap_plugin_audio_ports,
};
use clap_sys::ext::note_ports::{
    CLAP_EXT_NOTE_PORTS, CLAP_NOTE_DIALECT_CLAP, clap_note_port_info, clap_plugin_note_ports,
};
use clap_sys::id::CLAP_INVALID_ID;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::process::{CLAP_PROCESS_CONTINUE, clap_process, clap_process_status};

use crate::mode::Mode;

/// A new instance, which `destroy` frees.
pub(crate) fn instance(descriptor: &'static clap_plugin_descriptor) -> *const clap_plugin {
    Box::into_raw(Box::new(clap_plugin {
        desc: descriptor,
        plugin_data: ptr::null_mut(),
        init: Some(init),
        destroy: Some(destroy),
        activate: Some(activate),
        deactivate: Some(deactivate),
        start_processing: Some(start_processing),
        stop_processing: Some(deactivate),
        reset: Some(deactivate),
        process: Some(process),
        get_extension: Some(get_extension),
        on_main_thread: Some(deactivate),
    }))
}

unsafe extern "C" fn init(_plugin: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
    if let Mode::WaitInProcess(path) = Mode::current() {
        // A test that does not look is no worse off when this fails.
        let _ = std::fs::write(path.with_extension("destroyed"), b"");
    }
    // SAFETY: the host passes the instance [`instance`] made, once.
    drop(unsafe { Box::from_raw(plugin.cast_mut()) });
}

unsafe extern "C" fn activate(
    _plugin: *const clap_plugin,
    _rate: f64,
    _min: u32,
    _max: u32,
) -> bool {
    true
}

/// `deactivate`, `stop_processing`, `reset` and `on_main_thread`: nothing to do.
unsafe extern "C" fn deactivate(_plugin: *const clap_plugin) {}

unsafe extern "C" fn start_processing(_plugin: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn process(
    _plugin: *const clap_plugin,
    process: *const clap_process,
) -> clap_process_status {
    let sample = match Mode::current() {
        Mode::SegfaultInProcess => crate::os::segfault(),
        Mode::WaitInProcess(path) => {
            // A test that does not look is no worse off when this fails.
            let _ = std::fs::write(path.with_extension("entered"), b"");
            crate::os::wait_for(path);
            1.0
        }
        Mode::WorkgroupInProcess if !crate::workgroup::is_joined() => 0.0,
        _ => 1.0,
    };
    // SAFETY: the host passes a process whose lists and buffers are valid for this call.
    let process = unsafe { &*process };
    if process.audio_outputs_count > 0 {
        // SAFETY: the first output is the one port declared, with one channel of `frames_count` samples.
        unsafe {
            let output = &*process.audio_outputs;
            if !output.data32.is_null() {
                let channel = *output.data32;
                for frame in 0..process.frames_count as usize {
                    *channel.add(frame) = sample;
                }
            }
        }
    }
    let note = clap_event_note {
        header: clap_event_header {
            size: size_of::<clap_event_note>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_NOTE_ON,
            flags: 0,
        },
        note_id: -1,
        port_index: 0,
        channel: 0,
        key: 60,
        velocity: 1.0,
    };
    // SAFETY: the list and the event are valid, and the list copies the event.
    unsafe {
        let out = &*process.out_events;
        if let Some(push) = out.try_push {
            push(out, &raw const note.header);
        }
    }
    CLAP_PROCESS_CONTINUE
}

unsafe extern "C" fn get_extension(
    _plugin: *const clap_plugin,
    id: *const c_char,
) -> *const c_void {
    // SAFETY: the host passes a NUL-terminated extension id.
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_AUDIO_PORTS {
        (&raw const AUDIO_PORTS).cast()
    } else if id == CLAP_EXT_NOTE_PORTS {
        (&raw const NOTE_PORTS).cast()
    } else {
        ptr::null()
    }
}

static AUDIO_PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports {
    count: Some(audio_port_count),
    get: Some(audio_port),
};

static NOTE_PORTS: clap_plugin_note_ports = clap_plugin_note_ports {
    count: Some(note_port_count),
    get: Some(note_port),
};

/// `name` in a port's fixed field.
fn named<const N: usize>(name: &[u8]) -> [c_char; N] {
    let mut field = [0; N];
    for (to, &from) in field.iter_mut().zip(name) {
        *to = from as c_char;
    }
    field
}

unsafe extern "C" fn audio_port_count(_plugin: *const clap_plugin, is_input: bool) -> u32 {
    u32::from(!is_input)
}

unsafe extern "C" fn audio_port(
    _plugin: *const clap_plugin,
    index: u32,
    is_input: bool,
    info: *mut clap_audio_port_info,
) -> bool {
    if is_input || index != 0 {
        return false;
    }
    // SAFETY: the host passes an info to fill.
    unsafe {
        info.write(clap_audio_port_info {
            id: 0,
            name: named(b"out"),
            flags: CLAP_AUDIO_PORT_IS_MAIN,
            channel_count: 1,
            port_type: CLAP_PORT_MONO.as_ptr(),
            in_place_pair: CLAP_INVALID_ID,
        });
    }
    true
}

unsafe extern "C" fn note_port_count(_plugin: *const clap_plugin, is_input: bool) -> u32 {
    u32::from(!is_input)
}

unsafe extern "C" fn note_port(
    _plugin: *const clap_plugin,
    index: u32,
    is_input: bool,
    info: *mut clap_note_port_info,
) -> bool {
    if is_input || index != 0 {
        return false;
    }
    // SAFETY: the host passes an info to fill.
    unsafe {
        info.write(clap_note_port_info {
            id: 0,
            supported_dialects: CLAP_NOTE_DIALECT_CLAP,
            preferred_dialect: CLAP_NOTE_DIALECT_CLAP,
            name: named(b"notes"),
        });
    }
    true
}
