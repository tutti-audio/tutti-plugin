//! One plugin instance: the lifecycle the host drives, the extension table and a block that applies parameter
//! events and renders nothing yet.

use std::ffi::{c_char, c_void};
use std::ptr;

use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::events::{
    CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_MIDI_SYSEX, CLAP_EVENT_NOTE_CHOKE,
    CLAP_EVENT_NOTE_END, CLAP_EVENT_NOTE_EXPRESSION, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON,
    CLAP_EVENT_PARAM_GESTURE_BEGIN, CLAP_EVENT_PARAM_GESTURE_END, CLAP_EVENT_PARAM_MOD,
    CLAP_EVENT_PARAM_VALUE, CLAP_NOTE_EXPRESSION_BRIGHTNESS, CLAP_NOTE_EXPRESSION_EXPRESSION,
    CLAP_NOTE_EXPRESSION_PAN, CLAP_NOTE_EXPRESSION_PRESSURE, CLAP_NOTE_EXPRESSION_TUNING,
    CLAP_NOTE_EXPRESSION_VIBRATO, CLAP_NOTE_EXPRESSION_VOLUME, CLAP_TRANSPORT_HAS_BEATS_TIMELINE,
    CLAP_TRANSPORT_HAS_SECONDS_TIMELINE, CLAP_TRANSPORT_HAS_TEMPO,
    CLAP_TRANSPORT_HAS_TIME_SIGNATURE, clap_event_header, clap_event_midi, clap_event_midi_sysex,
    clap_event_note, clap_event_note_expression, clap_event_param_gesture, clap_event_param_mod,
    clap_event_param_value, clap_event_transport, clap_input_events, clap_output_events,
};
use clap_sys::ext::ambisonic::CLAP_EXT_AMBISONIC;
use clap_sys::ext::audio_ports::CLAP_EXT_AUDIO_PORTS;
use clap_sys::ext::audio_ports_activation::CLAP_EXT_AUDIO_PORTS_ACTIVATION;
use clap_sys::ext::audio_ports_config::{
    CLAP_EXT_AUDIO_PORTS_CONFIG, CLAP_EXT_AUDIO_PORTS_CONFIG_INFO,
    CLAP_EXT_AUDIO_PORTS_CONFIG_INFO_COMPAT,
};
use clap_sys::ext::configurable_audio_ports::CLAP_EXT_CONFIGURABLE_AUDIO_PORTS;
use clap_sys::ext::context_menu::CLAP_EXT_CONTEXT_MENU;
use clap_sys::ext::gui::CLAP_EXT_GUI;
use clap_sys::ext::latency::{CLAP_EXT_LATENCY, clap_plugin_latency};
use clap_sys::ext::log::{CLAP_EXT_LOG, CLAP_LOG_WARNING, clap_host_log};
use clap_sys::ext::note_ports::CLAP_EXT_NOTE_PORTS;
use clap_sys::ext::params::CLAP_EXT_PARAMS;
use clap_sys::ext::posix_fd_support::CLAP_EXT_POSIX_FD_SUPPORT;
use clap_sys::ext::preset_load::CLAP_EXT_PRESET_LOAD;
use clap_sys::ext::render::{
    CLAP_EXT_RENDER, CLAP_RENDER_OFFLINE, clap_plugin_render, clap_plugin_render_mode,
};
use clap_sys::ext::state::CLAP_EXT_STATE;
use clap_sys::ext::surround::CLAP_EXT_SURROUND;
use clap_sys::ext::tail::{CLAP_EXT_TAIL, clap_plugin_tail};
use clap_sys::ext::timer_support::CLAP_EXT_TIMER_SUPPORT;
use clap_sys::ext::track_info::CLAP_EXT_TRACK_INFO;
use clap_sys::host::clap_host;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::process::{
    CLAP_PROCESS_CONTINUE, CLAP_PROCESS_CONTINUE_IF_NOT_QUIET, CLAP_PROCESS_ERROR,
    CLAP_PROCESS_SLEEP, CLAP_PROCESS_TAIL, clap_process, clap_process_status,
};

use super::configs;
use super::menu;
use super::note_names::NOTE_NAME;
use super::param_indication::PARAM_INDICATION;
use super::preset_load::PRESET_LOAD;
use super::remote_controls::REMOTE_CONTROLS;
use super::track::{self, TRACK_INFO};
use super::{gui, is_id, notices, params, ports, run_loop, state};
use crate::core::gate;
use crate::core::modal;
use crate::core::script::Mode;
use crate::core::spec::{GAIN, LAST_MESSAGE, PARAMS, TONE};
use crate::core::trigger::{self, Edit};
use crate::core::{Core, NoteIn};
use crate::transcript::{Kind, field, note_address};
use clap_sys::ext::note_name::CLAP_EXT_NOTE_NAME;
use clap_sys::ext::param_indication::CLAP_EXT_PARAM_INDICATION;
use clap_sys::ext::remote_controls::CLAP_EXT_REMOTE_CONTROLS;
use clap_sys::ext::state_context::CLAP_EXT_STATE_CONTEXT;

/// What `create_plugin` hands the host: the `clap_plugin` first, so a pointer to one is a pointer to the other.
#[repr(C)]
pub(super) struct Instance {
    plugin: clap_plugin,
    pub(super) core: Core,
    /// The host, which outlives the plugin.
    pub(super) host: *const clap_host,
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
    let instance = unsafe { Instance::of(plugin) };
    instance.core.note(Kind::Init, 0, 0.0);
    // SAFETY: the host passed at creation is live, and its name and version are NUL-terminated strings or null.
    if let Some(host) = unsafe { instance.host.as_ref() } {
        let text = |s: *const c_char| {
            (!s.is_null()).then(|| {
                // SAFETY: not null, and NUL-terminated per the host.
                unsafe { std::ffi::CStr::from_ptr(s) }
                    .to_string_lossy()
                    .into_owned()
            })
        };
        instance.core.set_host(
            text(host.name).unwrap_or_default(),
            text(host.version).unwrap_or_default(),
        );
    }
    true
}

unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
    modal::assert_not_running();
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
    // The track may have been given before this, and holds.
    if core.trigger() != trigger::NO_TRACK {
        // SAFETY: as above.
        track::read(unsafe { Instance::of(plugin) }, false);
    }
    if core.trigger() == trigger::AT_ACTIVATION {
        // SAFETY: the host passed at creation is live, and this is its main thread.
        unsafe { notices::tell(Instance::of(plugin).host, trigger::AT_ACTIVATION) };
    }
    if core.trigger() == trigger::LATENCY_KNOB {
        // SAFETY: the host passed at creation is live, and this is its main thread, activating.
        unsafe { notices::tell(Instance::of(plugin).host, trigger::LATENCY) };
    }
    !core.script().refuse_activate && gate::pass()
}

unsafe extern "C" fn deactivate(plugin: *const clap_plugin) {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let instance = unsafe { Instance::of(plugin) };
    instance.core.note(Kind::Deactivate, 0, 0.0);
    // The information changes as it is deactivated, for a script that calls its host.
    if instance.core.script().call_host && instance.core.trigger() == trigger::INFO {
        // SAFETY: the host passed at creation is live, and this is its main thread.
        unsafe { notices::tell(instance.host, trigger::INFO) };
    }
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

unsafe extern "C" fn on_main_thread(plugin: *const clap_plugin) {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    let instance = unsafe { Instance::of(plugin) };
    instance.core.note(Kind::MainThread, 0, 0.0);
    // SAFETY: the host passed at creation is live, and this is its main thread.
    unsafe {
        match instance.core.trigger() {
            trigger::CALLBACK => notices::tell(instance.host, trigger::DIRTY),
            // Again, with no value loading: for a script whose blocks ask for this callback.
            trigger::INFO => notices::tell(instance.host, trigger::INFO),
            trigger::CALLBACK_AGAIN => notices::tell(instance.host, trigger::CALLBACK),
            _ => {}
        }
    }
}

/// Records the block's transport: its flags and each field they make valid.
fn note_transport(core: &Core, transport: Option<&clap_event_transport>) {
    let Some(t) = transport else {
        core.note(Kind::Transport, 0, 0.0);
        return;
    };
    core.note(Kind::Transport, t.flags, 1.0);
    let value = |field: u32, value: f64| core.note(Kind::TransportValue, field, value);
    if t.flags & CLAP_TRANSPORT_HAS_TEMPO != 0 {
        value(field::TEMPO, t.tempo);
        value(field::TEMPO_INCREMENT, t.tempo_inc);
    }
    if t.flags & CLAP_TRANSPORT_HAS_TIME_SIGNATURE != 0 {
        value(field::SIGNATURE_NUMERATOR, f64::from(t.tsig_num));
        value(field::SIGNATURE_DENOMINATOR, f64::from(t.tsig_denom));
    }
    if t.flags & CLAP_TRANSPORT_HAS_BEATS_TIMELINE != 0 {
        value(field::BEATS, t.song_pos_beats as f64);
        value(field::BAR_START, t.bar_start as f64);
        value(field::BAR_NUMBER, f64::from(t.bar_number));
        value(field::LOOP_START_BEATS, t.loop_start_beats as f64);
        value(field::LOOP_END_BEATS, t.loop_end_beats as f64);
    }
    if t.flags & CLAP_TRANSPORT_HAS_SECONDS_TIMELINE != 0 {
        value(field::SECONDS, t.song_pos_seconds as f64);
        value(field::LOOP_START_SECONDS, t.loop_start_seconds as f64);
        value(field::LOOP_END_SECONDS, t.loop_end_seconds as f64);
    }
}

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
        } else if header.type_ == CLAP_EVENT_NOTE_CHOKE {
            // SAFETY: a note choke is a `clap_event_note`.
            let event = unsafe { &*ptr::from_ref(header).cast::<clap_event_note>() };
            core.choke(NoteIn {
                on: false,
                port: u16::try_from(event.port_index).unwrap_or(u16::MAX),
                channel: u16::try_from(event.channel).unwrap_or(u16::MAX),
                key: u16::try_from(event.key).unwrap_or(u16::MAX),
                id: event.note_id,
                velocity: event.velocity,
                offset: header.time,
            });
        } else if header.type_ == CLAP_EVENT_PARAM_MOD {
            // SAFETY: a `CLAP_EVENT_PARAM_MOD` event is a `clap_event_param_mod`.
            let event = unsafe { &*ptr::from_ref(header).cast::<clap_event_param_mod>() };
            core.modulate(event.param_id, header.time, event.amount);
            let issued = params::cookie(event.param_id as usize);
            core.note(
                Kind::ParamCookie,
                event.param_id,
                f64::from(u8::from(event.cookie == issued)),
            );
        } else if header.type_ == CLAP_EVENT_NOTE_EXPRESSION {
            // SAFETY: a `CLAP_EVENT_NOTE_EXPRESSION` event is a `clap_event_note_expression`.
            let event = unsafe { &*ptr::from_ref(header).cast::<clap_event_note_expression>() };
            let address = note_address(
                u16::try_from(event.port_index).unwrap_or(u16::MAX),
                u16::try_from(event.channel).unwrap_or(u16::MAX),
                u16::try_from(event.key).unwrap_or(u16::MAX),
            );
            let id = u32::try_from(event.expression_id).unwrap_or(u32::MAX);
            core.record_note_event(
                Kind::Expression,
                (id, event.value),
                (address, event.note_id),
                header.time,
            );
        } else if header.type_ == CLAP_EVENT_MIDI {
            // SAFETY: a `CLAP_EVENT_MIDI` event is a `clap_event_midi`.
            let event = unsafe { &*ptr::from_ref(header).cast::<clap_event_midi>() };
            core.midi(event.port_index, event.data, header.time);
        } else if header.type_ == CLAP_EVENT_MIDI_SYSEX {
            // SAFETY: a `CLAP_EVENT_MIDI_SYSEX` event is a `clap_event_midi_sysex`.
            let event = unsafe { &*ptr::from_ref(header).cast::<clap_event_midi_sysex>() };
            let bytes = if event.buffer.is_null() {
                &[]
            } else {
                // SAFETY: the buffer is `size` bytes, valid for the block.
                unsafe { std::slice::from_raw_parts(event.buffer, event.size as usize) }
            };
            core.sysex(event.port_index, bytes, header.time);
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
    gate::at("block");
    core.note(
        Kind::Block,
        process.frames_count,
        if process.steady_time < 0 {
            -1.0
        } else {
            process.steady_time as f64
        },
    );
    // SAFETY: the transport is null or the host's, valid for this call.
    note_transport(core, unsafe { process.transport.as_ref() });
    // SAFETY: the buffers are the host's, valid for this call, as many as its counts say.
    unsafe { note_ports(core, process) };
    core.note(
        Kind::OutputLists,
        0,
        f64::from(u8::from(!process.out_events.is_null())),
    );
    core.begin_block();
    let latency = core.latency();
    // SAFETY: the event list is the host's, valid for this call.
    unsafe { apply_events(core, process.in_events) };
    if core.latency() != latency {
        // SAFETY: the host passed at creation is live, and `request_restart` is `[thread-safe]`.
        unsafe { notices::tell(instance.host, trigger::RESTART) };
    }
    let arrived = core.arrived();
    if let Some(
        told @ (trigger::RESTART
        | trigger::TAIL
        | trigger::PROCESS
        | trigger::CALLBACK
        | trigger::CALLBACK_AGAIN
        | trigger::MISUSE),
    ) = arrived
    {
        // SAFETY: the host passed at creation is live, and these calls are `[thread-safe]` or `[audio-thread]`.
        unsafe { notices::tell(instance.host, told) };
    }
    if let Some(told) = arrived {
        // SAFETY: the host's list, valid for this call.
        unsafe { emit_edits(process.out_events, told) };
    }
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
    if core.script().mode == Mode::Emit {
        // SAFETY: the host's list, valid for this call.
        unsafe { emit_events(process.out_events) };
    }
    if core.script().mode == Mode::Echo {
        // SAFETY: both lists are the host's, valid for this call.
        unsafe { echo_notes(process.in_events, process.out_events) };
    }
    if core.script().mode == Mode::MidiNotes {
        // SAFETY: the host's list, valid for this call.
        unsafe { emit_midi_notes(process.out_events) };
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
    match core.trigger() {
        trigger::STATUS_CONTINUE_IF_NOT_QUIET => CLAP_PROCESS_CONTINUE_IF_NOT_QUIET,
        trigger::STATUS_TAIL => CLAP_PROCESS_TAIL,
        trigger::STATUS_SLEEP => CLAP_PROCESS_SLEEP,
        _ => CLAP_PROCESS_CONTINUE,
    }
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

/// Pushes each note on and off of the input an octave up: the notes of [`Mode::Echo`].
///
/// # Safety
///
/// Each list is null or the host's, valid for the call.
unsafe fn echo_notes(input: *const clap_input_events, output: *const clap_output_events) {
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
        if header.space_id == CLAP_CORE_EVENT_SPACE_ID
            && matches!(header.type_, CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF)
        {
            // SAFETY: a note on or off is a `clap_event_note`.
            let mut note = unsafe { *ptr::from_ref(header).cast::<clap_event_note>() };
            note.key += 12;
            // SAFETY: the event is valid for the call, which copies it.
            unsafe { try_push(output, &note.header) };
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

/// The gesture and value events of the edits `told` names, at frame 0, the values plain.
///
/// # Safety
///
/// `events` is null or the block's output list.
pub(super) unsafe fn emit_edits(events: *const clap_output_events, told: u8) {
    // SAFETY: valid per the caller.
    let Some(try_push) = (unsafe { events.as_ref() }).and_then(|list| list.try_push) else {
        return;
    };
    let header = |size: usize, type_: u16| clap_event_header {
        size: size as u32,
        time: 0,
        space_id: CLAP_CORE_EVENT_SPACE_ID,
        type_,
        flags: 0,
    };
    let gesture = |type_, param_id| {
        let event = clap_event_param_gesture {
            header: header(size_of::<clap_event_param_gesture>(), type_),
            param_id,
        };
        // SAFETY: the event is valid for the call, which copies it.
        unsafe { try_push(events, &event.header) };
    };
    for &edit in trigger::edits(told) {
        match edit {
            Edit::Begin(id) => gesture(CLAP_EVENT_PARAM_GESTURE_BEGIN, id),
            Edit::End(id) => gesture(CLAP_EVENT_PARAM_GESTURE_END, id),
            Edit::Value(id, value) => {
                // Linear in the declared range, as a CLAP host reads it, and `Tone`'s too.
                let range = PARAMS.get(id as usize);
                let value = range.map_or(value, |p| p.min + value * (p.max - p.min));
                let event = clap_event_param_value {
                    header: header(size_of::<clap_event_param_value>(), CLAP_EVENT_PARAM_VALUE),
                    param_id: id,
                    cookie: ptr::null_mut(),
                    note_id: -1,
                    port_index: -1,
                    channel: -1,
                    key: -1,
                    value,
                };
                // SAFETY: the event is valid for the call, which copies it.
                unsafe { try_push(events, &event.header) };
            }
            Edit::StartGroup | Edit::FinishGroup | Edit::OpenEditor => {}
        }
    }
}

/// The events and values of a block of [`Mode::Emit`], in time order: what a host's output holds (notes, a channel
/// voice message, note expressions, three SysEx messages, parameter values) among what it does not (a system message,
/// a note-off of no one key, a note expression on no one port, a value of no parameter, one out of range), and a
/// gesture with no value.
///
/// # Safety
///
/// `events` is null or the block's output list.
unsafe fn emit_events(events: *const clap_output_events) {
    // SAFETY: valid per the caller.
    let Some(try_push) = (unsafe { events.as_ref() }).and_then(|list| list.try_push) else {
        return;
    };
    // SAFETY: every event pushed below is a whole event, valid for the call, which copies it.
    let push = |header: &clap_event_header| unsafe {
        try_push(events, header);
    };
    let header = |size: usize, time: u32, type_: u16| clap_event_header {
        size: size as u32,
        time,
        space_id: CLAP_CORE_EVENT_SPACE_ID,
        type_,
        flags: 0,
    };
    let note = |time, type_, note_id, key, velocity| clap_event_note {
        header: header(size_of::<clap_event_note>(), time, type_),
        note_id,
        port_index: 0,
        channel: 1,
        key,
        velocity,
    };
    let midi = |time, data| clap_event_midi {
        header: header(size_of::<clap_event_midi>(), time, CLAP_EVENT_MIDI),
        port_index: 0,
        data,
    };
    let value = |time, param_id, value| clap_event_param_value {
        header: header(
            size_of::<clap_event_param_value>(),
            time,
            CLAP_EVENT_PARAM_VALUE,
        ),
        param_id,
        cookie: ptr::null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value,
    };
    let (gain, tone) = (&PARAMS[GAIN as usize], &PARAMS[TONE as usize]);
    push(&value(0, gain.id, gain.plain(0.25)).header);
    // The middle of the declared range, which a host reads as 0.5 whatever `Tone`'s own map is.
    push(&value(0, tone.id, f64::midpoint(tone.min, tone.max)).header);
    push(&note(0, CLAP_EVENT_NOTE_ON, -1, 60, 0.5).header);
    push(&note(0, CLAP_EVENT_NOTE_ON, 7, 61, 0.75).header);
    push(&value(1, gain.id, gain.plain(0.75)).header);
    push(&midi(1, [0xB2, 74, 100]).header);
    push(&midi(1, [0xF8, 0, 0]).header);
    let message = [0xF0, 0x7D, 0xF7];
    let sysex = clap_event_midi_sysex {
        header: header(size_of::<clap_event_midi_sysex>(), 1, CLAP_EVENT_MIDI_SYSEX),
        port_index: 0,
        buffer: message.as_ptr(),
        size: 3,
    };
    push(&sysex.header);
    push(&note(2, CLAP_EVENT_NOTE_OFF, 7, 61, 0.25).header);
    push(&note(2, CLAP_EVENT_NOTE_OFF, -1, -1, 0.25).header);
    // Each expression of the header once, on the note of key 60; then one for every channel and key of the id 7, and
    // one on no one port, which is no event of any port.
    let expression = |expression_id, note_id, port_index, channel, key, value| {
        let event = clap_event_note_expression {
            header: header(
                size_of::<clap_event_note_expression>(),
                2,
                CLAP_EVENT_NOTE_EXPRESSION,
            ),
            expression_id,
            note_id,
            port_index,
            channel,
            key,
            value,
        };
        push(&event.header);
    };
    expression(CLAP_NOTE_EXPRESSION_BRIGHTNESS, -1, 0, 1, 60, 0.5);
    expression(CLAP_NOTE_EXPRESSION_VOLUME, -1, 0, 1, 60, 2.0);
    expression(CLAP_NOTE_EXPRESSION_PAN, -1, 0, 1, 60, 0.25);
    expression(CLAP_NOTE_EXPRESSION_VIBRATO, -1, 0, 1, 60, 0.25);
    expression(CLAP_NOTE_EXPRESSION_EXPRESSION, -1, 0, 1, 60, 0.75);
    expression(CLAP_NOTE_EXPRESSION_PRESSURE, -1, 0, 1, 60, 0.125);
    expression(CLAP_NOTE_EXPRESSION_TUNING, 7, 0, -1, -1, 15.0);
    expression(CLAP_NOTE_EXPRESSION_TUNING, 7, -1, 1, 61, 15.0);
    let message = [0xF0, 0x7D, 1, 2, 3, 4, 5, 0xF7];
    let longer = clap_event_midi_sysex {
        header: header(size_of::<clap_event_midi_sysex>(), 2, CLAP_EVENT_MIDI_SYSEX),
        port_index: 0,
        buffer: message.as_ptr(),
        size: 8,
    };
    push(&longer.header);
    push(&value(3, 99, 0.5).header);
    push(&value(3, gain.id, 100.0).header);
    for type_ in [CLAP_EVENT_PARAM_GESTURE_BEGIN, CLAP_EVENT_PARAM_GESTURE_END] {
        let gesture = clap_event_param_gesture {
            header: header(size_of::<clap_event_param_gesture>(), 3, type_),
            param_id: gain.id,
        };
        push(&gesture.header);
    }
    let message = [0xF0, 0x7E, 0xF7];
    let last = clap_event_midi_sysex {
        header: header(size_of::<clap_event_midi_sysex>(), 3, CLAP_EVENT_MIDI_SYSEX),
        port_index: 0,
        buffer: message.as_ptr(),
        size: 3,
    };
    push(&last.header);
}

/// The notes of a block of [`Mode::MidiNotes`], on port 0 and channel 1: a Note On of key 60 and one of key 61, then
/// key 60 released by a Note On of velocity 0 and key 61 by a Note Off.
///
/// # Safety
///
/// `events` is null or the block's output list.
unsafe fn emit_midi_notes(events: *const clap_output_events) {
    // SAFETY: valid per the caller.
    let Some(try_push) = (unsafe { events.as_ref() }).and_then(|list| list.try_push) else {
        return;
    };
    let notes = [
        [0x91, 60, 100],
        [0x91, 61, 1],
        [0x91, 60, 0],
        [0x81, 61, 32],
    ];
    for (time, data) in (0..).zip(notes) {
        let event = clap_event_midi {
            header: clap_event_header {
                size: size_of::<clap_event_midi>() as u32,
                time,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_: CLAP_EVENT_MIDI,
                flags: 0,
            },
            port_index: 0,
            data,
        };
        // SAFETY: a whole event, valid for the call, which copies it.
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
    if let Some(second) = outputs.get(1).filter(|_| main.channel_count > 0) {
        // SAFETY: the host's buffers, valid for this call, of `n` samples a channel.
        unsafe { render_second(core, main, second, n) };
    }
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

/// Renders the second output from the main input, in the block's width.
///
/// # Safety
///
/// `main` has a channel, and each channel of both buffers is `n` samples.
unsafe fn render_second(core: &Core, main: &clap_audio_buffer, out: &clap_audio_buffer, n: usize) {
    for c in 0..out.channel_count as usize {
        // SAFETY: as in `render`.
        unsafe {
            if out.data64.is_null() {
                core.render_second::<f32>(
                    c,
                    channel(main.data32, 0, n),
                    channel_mut(out.data32, c, n),
                );
            } else {
                core.render_second::<f64>(
                    c,
                    channel(main.data64, 0, n),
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

unsafe extern "C" fn hard_realtime(plugin: *const clap_plugin) -> bool {
    // SAFETY: the host calls with the pointer `create_plugin` returned.
    unsafe { Instance::of(plugin) }.core.trigger() == trigger::HARD_REALTIME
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
    unsafe { Instance::of(plugin) }.core.latency()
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
        if is_id(id, CLAP_EXT_AUDIO_PORTS_CONFIG)
            && matches!(
                Instance::of(plugin).core.trigger(),
                trigger::PORT_CONFIGS
                    | trigger::PORT_CONFIGS_WITHOUT_INFO
                    | trigger::PORT_CONFIGS_UNREADABLE
            )
        {
            return configs::table();
        }
        if (is_id(id, CLAP_EXT_AUDIO_PORTS_CONFIG_INFO)
            || is_id(id, CLAP_EXT_AUDIO_PORTS_CONFIG_INFO_COMPAT))
            && Instance::of(plugin).core.trigger() == trigger::PORT_CONFIGS
        {
            return configs::info_table();
        }
        if is_id(id, CLAP_EXT_GUI) && Instance::of(plugin).core.trigger() != trigger::NO_EDITOR {
            return gui::table();
        }
        if is_id(id, CLAP_EXT_TIMER_SUPPORT) {
            return run_loop::timers();
        }
        if is_id(id, CLAP_EXT_POSIX_FD_SUPPORT) {
            return run_loop::fds();
        }
        if is_id(id, CLAP_EXT_CONTEXT_MENU) {
            return (&raw const menu::TABLE).cast();
        }
        if is_id(id, CLAP_EXT_TRACK_INFO)
            && Instance::of(plugin).core.trigger() != trigger::NO_TRACK
        {
            return (&raw const TRACK_INFO).cast();
        }
        if is_id(id, CLAP_EXT_PRESET_LOAD)
            && Instance::of(plugin).core.trigger() != trigger::NO_PRESET_LOAD
        {
            return (&raw const PRESET_LOAD).cast();
        }
        if is_id(id, CLAP_EXT_REMOTE_CONTROLS)
            && Instance::of(plugin).core.trigger() != trigger::NO_CONTROL_PAGES
        {
            return (&raw const REMOTE_CONTROLS).cast();
        }
        if is_id(id, CLAP_EXT_PARAM_INDICATION)
            && Instance::of(plugin).core.trigger() != trigger::NO_INDICATION
        {
            return (&raw const PARAM_INDICATION).cast();
        }
        if is_id(id, CLAP_EXT_NOTE_NAME)
            && Instance::of(plugin).core.trigger() != trigger::NO_PITCH_NAMES
        {
            return (&raw const NOTE_NAME).cast();
        }
        // `state-context.h`: a plugin that has it has `clap.state` too.
        if is_id(id, CLAP_EXT_STATE_CONTEXT)
            && !matches!(
                Instance::of(plugin).core.trigger(),
                trigger::NO_STATE_EXTENSION | trigger::NO_STATE_CONTEXT
            )
        {
            return state::context_table();
        }
        if is_id(id, CLAP_EXT_SURROUND) {
            return ports::surround();
        }
        if is_id(id, CLAP_EXT_AMBISONIC) {
            return ports::ambisonic();
        }
        if is_id(id, CLAP_EXT_RENDER) {
            return (&raw const RENDER).cast();
        }
        if is_id(id, CLAP_EXT_PARAMS) && !super::presets::is_file("no-params") {
            params::table()
        } else if is_id(id, CLAP_EXT_AUDIO_PORTS) {
            ports::audio_ports()
        } else if is_id(id, CLAP_EXT_AUDIO_PORTS_ACTIVATION) {
            ports::activation()
        } else if is_id(id, CLAP_EXT_NOTE_PORTS) {
            ports::note_ports()
        } else if is_id(id, CLAP_EXT_STATE)
            && Instance::of(plugin).core.trigger() != trigger::NO_STATE_EXTENSION
        {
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
