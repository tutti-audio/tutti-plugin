//! One plugin instance: the lifecycle the host drives, the extension table and a block that applies parameter
//! events and renders nothing yet.

use std::ffi::{c_char, c_void};
use std::ptr;

use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::events::{
    CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_NOTE_END, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON,
    CLAP_EVENT_PARAM_VALUE, clap_event_header, clap_event_note, clap_event_param_value,
    clap_input_events, clap_output_events,
};
use clap_sys::ext::audio_ports::CLAP_EXT_AUDIO_PORTS;
use clap_sys::ext::audio_ports_activation::CLAP_EXT_AUDIO_PORTS_ACTIVATION;
use clap_sys::ext::configurable_audio_ports::CLAP_EXT_CONFIGURABLE_AUDIO_PORTS;
use clap_sys::ext::latency::{CLAP_EXT_LATENCY, clap_plugin_latency};
use clap_sys::ext::log::{CLAP_EXT_LOG, CLAP_LOG_WARNING, clap_host_log};
use clap_sys::ext::note_ports::CLAP_EXT_NOTE_PORTS;
use clap_sys::ext::params::CLAP_EXT_PARAMS;
use clap_sys::ext::render::{
    CLAP_EXT_RENDER, CLAP_RENDER_OFFLINE, clap_plugin_render, clap_plugin_render_mode,
};
use clap_sys::ext::state::CLAP_EXT_STATE;
use clap_sys::ext::tail::{CLAP_EXT_TAIL, clap_plugin_tail};
use clap_sys::host::clap_host;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::process::{
    CLAP_PROCESS_CONTINUE, CLAP_PROCESS_ERROR, clap_process, clap_process_status,
};

use super::{is_id, params, ports, state};
use crate::core::spec::{LAST_MESSAGE, PARAMS};
use crate::core::{Core, NoteIn};
use crate::transcript::Kind;

/// What `create_plugin` hands the host: the `clap_plugin` first, so a pointer to one is a pointer to the other.
#[repr(C)]
pub(super) struct Instance {
    plugin: clap_plugin,
    pub(super) core: Core,
    /// The host, which outlives the plugin.
    host: *const clap_host,
}

impl Instance {
    /// Creates an instance the host owns until it calls `destroy`.
    pub(super) fn create(
        desc: &'static clap_plugin_descriptor,
        host: *const clap_host,
    ) -> *const clap_plugin {
        let raw = Box::into_raw(Box::new(Instance {
            plugin: clap_plugin {
                desc,
                plugin_data: ptr::null_mut(),
                init: Some(init),
                destroy: Some(destroy),
                activate: Some(activate),
                deactivate: Some(deactivate),
                start_processing: Some(start_processing),
                stop_processing: Some(stop_processing),
                reset: Some(reset),
                process: Some(process),
                get_extension: Some(get_extension),
                on_main_thread: Some(on_main_thread),
            },
            core: Core::new(),
            host,
        }));
        // SAFETY: `raw` is the box just leaked, not yet shared.
        unsafe { (*raw).plugin.plugin_data = raw.cast() };
        raw.cast()
    }

    /// The instance behind a plugin pointer the host holds.
    ///
    /// # Safety
    ///
    /// `plugin` is a pointer `create_plugin` returned that `destroy` has not consumed.
    pub(super) unsafe fn of<'a>(plugin: *const clap_plugin) -> &'a Instance {
        // SAFETY: `Instance` is `repr(C)` with the `clap_plugin` first, and the host keeps the instance alive.
        unsafe { &*plugin.cast::<Instance>() }
    }
}

unsafe extern "C" fn init(plugin: *const clap_plugin) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    unsafe { Instance::of(plugin) }
        .core
        .note(Kind::Init, 0, 0.0);
    true
}

unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
    // SAFETY: the host calls with the pointer `create_plugin` returned, which is not destroyed yet.
    let instance = unsafe { Instance::of(plugin) };
    if instance.core.script().log_at_destroy {
        // SAFETY: the host passed at creation is live until `destroy` returns.
        unsafe { log(instance.host, LAST_MESSAGE) };
    }
    instance.core.terminate();
    // SAFETY: the host calls once, with the pointer `create_plugin` returned, from a leaked `Box<Instance>`.
    drop(unsafe { Box::from_raw(plugin.cast_mut().cast::<Instance>()) });
}

/// Logs `message` through the host's `clap.log` as a warning, when it has one.
///
/// # Safety
///
/// `host` is null or the live host the plugin was created with.
unsafe fn log(host: *const clap_host, message: &std::ffi::CStr) {
    // SAFETY: the caller's contract.
    let Some(get_extension) = (unsafe { host.as_ref() }).and_then(|host| host.get_extension) else {
        return;
    };
    // SAFETY: the host's own function with its own pointer and a NUL-terminated id.
    let extension = unsafe { get_extension(host, CLAP_EXT_LOG.as_ptr()) };
    // SAFETY: a `clap.log` extension pointer is a `clap_host_log` of the host's, or null.
    let Some(log) = (unsafe { extension.cast::<clap_host_log>().as_ref() }).and_then(|it| it.log)
    else {
        return;
    };
    // SAFETY: the host's own function with its own pointer and a NUL-terminated message.
    unsafe { log(host, CLAP_LOG_WARNING, message.as_ptr()) };
}

unsafe extern "C" fn activate(plugin: *const clap_plugin, rate: f64, min: u32, max: u32) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let core = &unsafe { Instance::of(plugin) }.core;
    core.note(Kind::MinBlock, min, 0.0);
    core.note(Kind::Activate, max, rate);
    !core.script().refuse_activate
}

unsafe extern "C" fn deactivate(plugin: *const clap_plugin) {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    unsafe { Instance::of(plugin) }
        .core
        .note(Kind::Deactivate, 0, 0.0);
}

unsafe extern "C" fn start_processing(plugin: *const clap_plugin) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    unsafe { Instance::of(plugin) }
        .core
        .note(Kind::StartProcessing, 0, 0.0);
    true
}

unsafe extern "C" fn stop_processing(plugin: *const clap_plugin) {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    unsafe { Instance::of(plugin) }
        .core
        .note(Kind::StopProcessing, 0, 0.0);
}

unsafe extern "C" fn reset(plugin: *const clap_plugin) {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let core = &unsafe { Instance::of(plugin) }.core;
    core.note(Kind::Reset, 0, 0.0);
    core.clear_audio();
}

unsafe extern "C" fn on_main_thread(_plugin: *const clap_plugin) {}

/// Applies every parameter value and note in a host's event list, in its order.
///
/// # Safety
///
/// `events` is null or a valid input event list.
pub(super) unsafe fn apply_events(core: &Core, events: *const clap_input_events) {
    // SAFETY: valid per the caller.
    let Some(list) = (unsafe { events.as_ref() }) else {
        return;
    };
    let (Some(size), Some(get)) = (list.size, list.get) else {
        return;
    };
    // SAFETY: `list` is valid.
    for i in 0..unsafe { size(events) } {
        // SAFETY: an index below the list's size names an event it owns for this call.
        let header = unsafe { get(events, i) };
        // SAFETY: the list returns a valid event header.
        let Some(header) = (unsafe { header.as_ref() }) else {
            continue;
        };
        if header.space_id != CLAP_CORE_EVENT_SPACE_ID {
            continue;
        }
        if matches!(header.type_, CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF) {
            // SAFETY: a note on or off is a `clap_event_note`.
            let event = unsafe { &*ptr::from_ref(header).cast::<clap_event_note>() };
            core.play(NoteIn {
                on: header.type_ == CLAP_EVENT_NOTE_ON,
                port: u16::try_from(event.port_index).unwrap_or(u16::MAX),
                channel: u16::try_from(event.channel).unwrap_or(u16::MAX),
                key: u16::try_from(event.key).unwrap_or(u16::MAX),
                id: event.note_id,
                velocity: event.velocity,
                offset: header.time,
            });
        } else if header.type_ == CLAP_EVENT_PARAM_VALUE {
            // SAFETY: a `CLAP_EVENT_PARAM_VALUE` event is a `clap_event_param_value`.
            let event = unsafe { &*ptr::from_ref(header).cast::<clap_event_param_value>() };
            core.automate(event.param_id, header.time, event.value, event.value);
            // Ids are the positions the plugin lists them at.
            let issued = params::cookie(event.param_id as usize);
            core.note(
                Kind::ParamCookie,
                event.param_id,
                f64::from(u8::from(event.cookie == issued)),
            );
        }
    }
}

unsafe extern "C" fn process(
    plugin: *const clap_plugin,
    process: *const clap_process,
) -> clap_process_status {
    // SAFETY: the host calls with the pointer `create_plugin` returned and a valid `clap_process`.
    let (instance, process) = unsafe { (Instance::of(plugin), process.as_ref()) };
    let core = &instance.core;
    let Some(process) = process else {
        return CLAP_PROCESS_ERROR;
    };
    core.note(
        Kind::Block,
        process.frames_count,
        if process.steady_time < 0 {
            -1.0
        } else {
            process.steady_time as f64
        },
    );
    // SAFETY: the buffers are the host's, valid for this call, as many as its counts say.
    unsafe { note_ports(core, process) };
    core.note(
        Kind::OutputLists,
        0,
        f64::from(u8::from(!process.out_events.is_null())),
    );
    core.begin_block();
    // SAFETY: the event list is the host's, valid for this call.
    unsafe { apply_events(core, process.in_events) };
    if core.script().end_notes {
        // SAFETY: both lists are the host's, valid for this call.
        unsafe { end_notes(process.in_events, process.out_events) };
    }
    if core.script().call_host {
        // SAFETY: the host passed at creation is live, and `request_callback` is `[thread-safe]`.
        let ask = unsafe { instance.host.as_ref() }.and_then(|host| host.request_callback);
        if let Some(ask) = ask {
            // SAFETY: as above.
            unsafe { ask(instance.host) };
        }
    }
    if core.script().emit_output {
        // SAFETY: the event list is the host's, valid for this call.
        unsafe { emit(process.out_events) };
    }
    if core.script().refuse_process {
        return CLAP_PROCESS_ERROR;
    }
    // SAFETY: as above; the host's buffers hold `frames_count` samples each.
    unsafe { render(core, process) };
    CLAP_PROCESS_CONTINUE
}

/// Ends every note the input list starts.
///
/// # Safety
///
/// Each list is null or the host's, valid for the call.
unsafe fn end_notes(input: *const clap_input_events, output: *const clap_output_events) {
    // SAFETY: valid per the caller.
    let (Some(list), Some(out)) = (unsafe { input.as_ref() }, unsafe { output.as_ref() }) else {
        return;
    };
    let (Some(size), Some(get), Some(try_push)) = (list.size, list.get, out.try_push) else {
        return;
    };
    // SAFETY: `list` is valid.
    for i in 0..unsafe { size(input) } {
        // SAFETY: an index below the list's size names an event it owns for this call, or null.
        let Some(header) = (unsafe { get(input, i).as_ref() }) else {
            continue;
        };
        if header.space_id == CLAP_CORE_EVENT_SPACE_ID && header.type_ == CLAP_EVENT_NOTE_ON {
            // SAFETY: a note on is a `clap_event_note`.
            let on = unsafe { *ptr::from_ref(header).cast::<clap_event_note>() };
            let end = clap_event_note {
                header: clap_event_header {
                    type_: CLAP_EVENT_NOTE_END,
                    ..on.header
                },
                ..on
            };
            // SAFETY: the event is valid for the call, which copies it.
            unsafe { try_push(output, &end.header) };
        }
    }
}

/// Pushes three values of the first parameter, at frames 0, 1 and 2.
///
/// # Safety
///
/// `events` is null or the host's list, valid for the call.
unsafe fn emit(events: *const clap_output_events) {
    // SAFETY: valid per the caller.
    let Some(try_push) = (unsafe { events.as_ref() }).and_then(|list| list.try_push) else {
        return;
    };
    for time in 0..3 {
        let event = clap_event_param_value {
            header: clap_event_header {
                size: size_of::<clap_event_param_value>() as u32,
                time,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_: CLAP_EVENT_PARAM_VALUE,
                flags: 0,
            },
            param_id: PARAMS[0].id,
            cookie: ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: PARAMS[0].default,
        };
        // SAFETY: the event is valid for the call, which copies it.
        unsafe { try_push(events, &event.header) };
    }
}

/// The host's buffers of one direction.
///
/// # Safety
///
/// `buffers` is null or `count` buffers, valid for the call.
unsafe fn buffers<'a>(buffers: *const clap_audio_buffer, count: u32) -> &'a [clap_audio_buffer] {
    if buffers.is_null() {
        &[]
    } else {
        // SAFETY: `count` buffers per the caller.
        unsafe { std::slice::from_raw_parts(buffers, count as usize) }
    }
}

/// Records each port's channels and each input's silence flags.
///
/// # Safety
///
/// `process` is the host's, valid for the call.
unsafe fn note_ports(core: &Core, process: &clap_process) {
    // SAFETY: as many buffers as the counts say.
    let (inputs, outputs) = unsafe {
        (
            buffers(process.audio_inputs, process.audio_inputs_count),
            buffers(process.audio_outputs, process.audio_outputs_count),
        )
    };
    for (direction, ports) in [(0, inputs), (1 << 16, outputs)] {
        for (index, port) in (0..).zip(ports) {
            core.note(
                Kind::BusChannels,
                direction + index,
                f64::from(port.channel_count),
            );
        }
    }
    for (index, port) in (0..).zip(inputs) {
        core.note(Kind::BusSilence, index, port.constant_mask as f64);
    }
}

/// Renders the main output from the main and aux inputs, in the block's width.
///
/// # Safety
///
/// `process` is the host's, valid for the call, each channel `frames_count` samples.
unsafe fn render(core: &Core, process: &clap_process) {
    // SAFETY: as many buffers as the counts say.
    let (inputs, outputs) = unsafe {
        (
            buffers(process.audio_inputs, process.audio_inputs_count),
            buffers(process.audio_outputs, process.audio_outputs_count),
        )
    };
    let n = process.frames_count as usize;
    let (Some(main), Some(out)) = (inputs.first(), outputs.first()) else {
        return;
    };
    let aux = inputs.get(1).filter(|aux| aux.channel_count > 0);
    for c in 0..out.channel_count.min(main.channel_count) as usize {
        // SAFETY: the host gives `data32` or `data64`, `channel_count` pointers to `frames_count` samples.
        unsafe {
            if out.data64.is_null() {
                core.render::<f32>(
                    c,
                    channel(main.data32, c, n),
                    aux.map(|aux| channel(aux.data32, 0, n)),
                    channel_mut(out.data32, c, n),
                );
            } else {
                core.render::<f64>(
                    c,
                    channel(main.data64, c, n),
                    aux.map(|aux| channel(aux.data64, 0, n)),
                    channel_mut(out.data64, c, n),
                );
            }
        }
    }
}

/// # Safety
///
/// `channels` holds more than `c` pointers, the `c`th to `n` samples.
unsafe fn channel<'a, S>(channels: *mut *mut S, c: usize, n: usize) -> &'a [S] {
    // SAFETY: per the caller.
    unsafe { std::slice::from_raw_parts(*channels.add(c), n) }
}

/// # Safety
///
/// As [`channel`], and nothing else holds the channel for the call.
unsafe fn channel_mut<'a, S>(channels: *mut *mut S, c: usize, n: usize) -> &'a mut [S] {
    // SAFETY: per the caller.
    unsafe { std::slice::from_raw_parts_mut(*channels.add(c), n) }
}

static RENDER: clap_plugin_render = clap_plugin_render {
    has_hard_realtime_requirement: Some(hard_realtime),
    set: Some(render_set),
};

unsafe extern "C" fn hard_realtime(_plugin: *const clap_plugin) -> bool {
    false
}

unsafe extern "C" fn render_set(plugin: *const clap_plugin, mode: clap_plugin_render_mode) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let core = &unsafe { Instance::of(plugin) }.core;
    let offline = mode == CLAP_RENDER_OFFLINE;
    core.note(Kind::RenderMode, 0, f64::from(u8::from(offline)));
    !(offline && core.script().refuse_offline)
}

static LATENCY: clap_plugin_latency = clap_plugin_latency { get: Some(latency) };
static TAIL: clap_plugin_tail = clap_plugin_tail { get: Some(tail) };

unsafe extern "C" fn latency(plugin: *const clap_plugin) -> u32 {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    unsafe { Instance::of(plugin) }.core.script().latency()
}

unsafe extern "C" fn tail(plugin: *const clap_plugin) -> u32 {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    unsafe { Instance::of(plugin) }.core.script().tail_frames()
}

unsafe extern "C" fn get_extension(plugin: *const clap_plugin, id: *const c_char) -> *const c_void {
    // SAFETY: the host passes a NUL-terminated extension id.
    unsafe {
        if is_id(id, CLAP_EXT_CONFIGURABLE_AUDIO_PORTS) {
            return if Instance::of(plugin).core.script().fixed_layout {
                ptr::null()
            } else {
                ports::configurable()
            };
        }
        if is_id(id, CLAP_EXT_RENDER) {
            return (&raw const RENDER).cast();
        }
        if is_id(id, CLAP_EXT_PARAMS) {
            params::table()
        } else if is_id(id, CLAP_EXT_AUDIO_PORTS) {
            ports::audio_ports()
        } else if is_id(id, CLAP_EXT_AUDIO_PORTS_ACTIVATION) {
            ports::activation()
        } else if is_id(id, CLAP_EXT_NOTE_PORTS) {
            ports::note_ports()
        } else if is_id(id, CLAP_EXT_STATE) {
            state::table()
        } else if is_id(id, CLAP_EXT_LATENCY) {
            (&raw const LATENCY).cast()
        } else if is_id(id, CLAP_EXT_TAIL) {
            (&raw const TAIL).cast()
        } else {
            ptr::null()
        }
    }
}
