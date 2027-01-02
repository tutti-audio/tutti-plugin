//! What the plugin tells its host, and when: the value of the `Script` parameter (`0..=255`, the normalized value
//! times 255) names one thing.
//!
//! It is told when the value arrives on the main thread (a state restored into the plugin), and, for the CLAP calls a
//! plugin may make from `process` (and [`MISUSE`], which a host is to count), when it arrives there.
//! [`AT_ACTIVATION`] and [`REMAP_AT_ACTIVATION`] are told when the plugin is activated instead. A trigger a format has
//! no call for tells nothing.
//!
//! | trigger | CLAP | VST 3 |
//! |---|---|---|
//! | [`RESTART`] | `request_restart` | `kPrefetchableSupportChanged` |
//! | [`LATENCY`] | `latency.changed` | `kLatencyChanged` |
//! | [`AUDIO_PORTS`] | `audio_ports.rescan(CHANNEL_COUNT)` | `kIoChanged` |
//! | [`NOTE_PORTS`] | `note_ports.rescan(ALL)` | `kIoChanged` |
//! | [`RELOAD`] | | `kReloadComponent` |
//! | [`AUDIO_NAMES`] | `audio_ports.rescan(NAMES)` | `kIoTitlesChanged` |
//! | [`NOTE_NAMES`] | `note_ports.rescan(NAMES)` | `kIoTitlesChanged` |
//! | [`VALUES`] | `params.rescan(VALUES)` | `kParamValuesChanged` |
//! | [`TEXT`] | `params.rescan(TEXT)` | `kParamTitlesChanged` |
//! | [`INFO`] | `params.rescan(INFO)` | `kParamIDMappingChanged` |
//! | [`ALL_PARAMS`] | `params.rescan(ALL)` | `kParamTitlesChanged` |
//! | [`TAIL`] | `tail.changed` | (the tail is the script word's) |
//! | [`DIRTY`] | `state.mark_dirty` | `setDirty(true)` |
//! | [`PITCH_NAMES`] | `note_name.changed`, the kick renamed | `notifyProgramListChange` of the drums' list, likewise |
//! | [`CONTROL_PAGES`] | `remote_controls.changed`, then `suggest_page` of page 7 and page 9 | |
//! | [`BUS_UNITS`] | | `notifyUnitByBusChange`, the drums moved from channel 9 to 11 |
//! | [`PROCESS`] | `request_process` | |
//! | [`FLUSH`] | `params.request_flush` | |
//! | [`CALLBACK`] | `request_callback`; `on_main_thread` then calls `mark_dirty` | |
//! | [`CALLBACK_AGAIN`] | `request_callback`, and again from each `on_main_thread` | |
//! | [`EVERYTHING`] | all of the above but the callbacks and `ALL_PARAMS`, last first | likewise |
//! | [`TWICE`] | `mark_dirty` and `params.rescan(VALUES)`, each twice | likewise |
//! | [`CLEAR`] | `params.clear` of several parameters and flags | |
//! | [`CLEAR_MANY`], [`CLEAR_MORE`] | `params.clear` of 200 parameters it does not have, from 1000 and 1200 on | |
//! | [`MISUSE`] | `params.clear` from a thread of its own | `setDirty` from a thread of its own (Audio Unit: a new latency, which it may) |
//! | [`FLOOD`] | [`FLOOD_COMMANDS`] calls of `params.clear` | as many of `requestOpenEditor` |
//! | [`MENU`] | a context menu for `Gain`: `can_popup` and `popup` | likewise: `createContextMenu` and `popup` |
//! | [`MENU_GLOBAL`] | a context menu about the plugin | likewise |
//! | [`MENU_TWICE`] | the menu about the plugin, then the one for `Gain` | likewise |
//! | [`AT_ACTIVATION`] | from `activate`: latency, tail, restart, values, dirty; from `apply_configuration`: ports | from `setActive(true)`, the controller: latency, restart, values, dirty |
//! | [`REMAP`] | | the MIDI mapping becomes `spec::remapped`, then `kMidiCCAssignmentChanged` |
//! | [`REMAP_AT_ACTIVATION`] | | from `setActive(true)`: as [`REMAP`] |
//!
//! The next name what the state calls answer from then on, and tell nothing:
//!
//! | trigger | CLAP | VST 3 |
//! |---|---|---|
//! | [`NO_COMPONENT_STATE`] | | the component's `getState` and `setState` answer `kNotImplemented` |
//! | [`NO_CONTROLLER_STATE`] | | the controller's `getState` and `setState` answer `kNotImplemented` |
//! | [`REFUSE_SAVE`] | `save` answers false | the component's `getState` answers `kResultFalse` |
//! | [`REFUSE_CONTROLLER_SAVE`] | | the controller's `getState` answers `kResultFalse` |
//! | [`REFUSE_LOAD`] | `load` answers false | the component's `setState` answers `kResultFalse` |
//! | [`REFUSE_CONTROLLER_LOAD`] | | the controller's `setState` answers `kResultFalse` |
//! | [`NO_STATE_EXTENSION`] | the plugin has no `clap.state` | |
//! | [`REFUSE_SET`] | | the controller's `setParamNormalized` answers `kResultFalse`, but for `Script` |
//! | [`REFUSE_GAIN_SET`] | | the controller's `setParamNormalized` of `Gain` above 0.5 answers `kResultFalse` |
//! | [`REFUSE_FLUSH`] | | a `process` of no frames answers `kResultFalse` |
//! | [`REFUSE_STOP`] | | `setProcessing(false)` answers `kResultFalse` |
//! | [`REFUSE_PORTS`] | from then on `audio_ports_activation.set_active` answers false | |
//! | [`EXTRA_FLAGS`] | `Mode` is also flagged bypass, enum and periodic | likewise (bypass, list, wrap-around) |
//! | [`SURROUND_AUX`] | the aux input is a 5.1 surround port | the aux input's arrangement is `k51` |
//! | [`AMBISONIC_AUX`] | the aux input is a first-order ambiX port | the aux input's arrangement is `kAmbi1stOrderACN` |
//! | [`HARD_REALTIME`] | `render.has_hard_realtime_requirement` answers true | |
//!
//! The next name what CLAP's `process` answers from then on, in place of `CLAP_PROCESS_CONTINUE`; VST 3's answers
//! nothing of the kind.
//!
//! | trigger | CLAP |
//! |---|---|
//! | [`STATUS_CONTINUE_IF_NOT_QUIET`] | `CLAP_PROCESS_CONTINUE_IF_NOT_QUIET` |
//! | [`STATUS_TAIL`] | `CLAP_PROCESS_TAIL` |
//! | [`STATUS_SLEEP`] | `CLAP_PROCESS_SLEEP` |
//!
//! The next name an extension the plugin then has or lacks, or what the plugin names its notes by:
//!
//! | trigger | CLAP | VST 3 |
//! |---|---|---|
//! | [`NO_PITCH_NAMES`] | the plugin has no `clap.note-name` | |
//! | [`NO_STATE_CONTEXT`] | the plugin has no `clap.state-context` | |
//! | [`PROGRAM_PARAM`] | | `Mode` is the program change parameter of unit `Bank`, with a program per step |
//! | [`NO_TRACK`] | the plugin has no `clap.track-info` | |
//! | [`NO_PRESET_LOAD`] | the plugin has no `clap.preset-load` | |
//! | [`NO_CONTROL_PAGES`] | the plugin has no `clap.remote-controls` | `getXmlRepresentationStream` answers `kNotImplemented` for every remote |
//! | [`CONTROL_PAGES_UNREADABLE`] | `remote_controls.get` answers false | the representation is not whole XML |
//! | [`CONTROL_PAGE_TEMPLATES`] | | the representation's page is made from a template |
//! | [`QUICK_CONTROLS`] | | the representation is for "Quick Controls 8 Cells" and not for "Generic 8 Cells" |
//! | [`NO_INDICATION`] | the plugin has no `clap.param-indication` | |
//! | [`REFUSE_AUTOMATION`] | | `setAutomationState` answers `kResultFalse` |
//! | [`PORT_CONFIGS`] | the plugin has `clap.audio-ports-config` and `clap.audio-ports-config-info` | |
//! | [`PORT_CONFIGS_WITHOUT_INFO`] | the plugin has `clap.audio-ports-config` alone | |
//! | [`PORT_CONFIGS_UNREADABLE`] | as [`PORT_CONFIGS_WITHOUT_INFO`], but the list counts one configuration more than it gives | |
//! | [`HUGE_PROGRAM_LIST`] | | as [`PROGRAM_PARAM`], but `Bank`'s list counts 2^20 + 1 programs |
//! | [`PROGRAM_UNREADABLE`] | | as [`PROGRAM_PARAM`], but `Mode`'s value reads NaN |
//!
//! The next are the fake editor's. Those that tell ask the host, on the main thread unless they say otherwise, and
//! record its answer; the others change what the editor answers from then on.
//!
//! | trigger | CLAP | VST 3 |
//! |---|---|---|
//! | [`EDITOR_RESIZE`] | `gui.request_resize` | `resizeView` |
//! | [`EDITOR_RESIZE_THREAD`] | likewise, from a thread of its own | likewise |
//! | [`OPEN_EDITOR`] | `gui.request_show` | `requestOpenEditor`, twice |
//! | [`EDITOR_SHOW_THREAD`] | `gui.request_show` from a thread of its own | |
//! | [`EDITOR_HIDE`] | `gui.request_hide` | |
//! | [`EDITOR_CLOSED`] | `gui.closed(true)` | |
//! | [`EDITOR_LOST`] | `gui.closed(false)` | |
//! | [`EDITOR_OVERFLOW`] | the size is `2^31` wide | the rect from -1 to `i32::MAX` |
//! | [`EDITOR_NEGATIVE`] | | the rect's right is left of its left |
//! | [`EDITOR_REFUSE_PARENT`] | `set_parent` answers false | `attached` answers `kResultFalse` |
//! | [`EDITOR_REFUSE_SHOW`] | `show` answers false | |
//! | [`EDITOR_REFUSE_SCALE`] | `set_scale` answers false | `setContentScaleFactor` answers `kResultFalse` |
//! | [`EDITOR_SCALE_LATE`] | | `setContentScaleFactor` answers `kNotInitialized` until the view is attached |
//! | [`EDITOR_X_ERROR`] | given its window, it makes an X11 error and waits for the server's answer (Linux) | likewise |
//! | [`EDITOR_GROWS`] | given a scale, the editor is its first size times as large, and asks for nothing | likewise |
//! | [`NO_EDITOR`] | the plugin has no `clap.gui` | `createView` answers null |
//! | [`EDITOR_OTHER_SYSTEM`] | only another window api | only another platform type |
//! | [`EDITOR_MODAL`] | a loop of the plugin's own on the main thread, then `state.mark_dirty` from it (Windows, macOS) | likewise, `setDirty(true)` |
//!
//! The next register with the host's run loop: CLAP through `clap.timer-support` and `clap.posix-fd-support`, VST 3
//! through `IRunLoop` of the host context (and, for [`FRAME_RUN_LOOP`], of the view's frame). The descriptors are
//! numbers of the plugin's own that name nothing, and each callback is recorded. A host that offers none of it is not
//! asked.
//!
//! | trigger | CLAP | VST 3 |
//! |---|---|---|
//! | [`TIMER`] | a timer of the first of `run_loop::PERIODS`, slot 0 | likewise |
//! | [`SECOND_TIMER`] | a timer of the second period, slot 1 | likewise |
//! | [`TIMER_KILLER`] | slots 0 and 1, both of the first period; slot 0's callback unregisters slot 1 | likewise |
//! | [`TIMERS_OFF`] | unregisters slots 0 and 1 | likewise |
//! | [`FDS`] | the first descriptor to be read, the second to be written and for its errors | handler 0 the first, handler 1 the second and the first |
//! | [`FDS_OFF`] | unregisters both | unregisters handlers 0 and 1 |
//! | [`FRAME_RUN_LOOP`] | | through the view's frame: a timer, slot 2, and the third descriptor |
//!
//! The next are for a host that serves the run loop itself, and say what happened by marking the state dirty. Their
//! descriptor is one end of a pipe of the plugin's own, so it can be ready (unix).
//!
//! | trigger | what is registered, and what its callbacks do |
//! |---|---|
//! | [`TIMER_DIRTY`] | a timer of the first period, slot 0; its third call marks the state dirty and unregisters it |
//! | [`FD_LATER`] | the empty pipe, to be read, and that timer; the timer's first call writes a byte and unregisters the timer; the descriptor's callback leaves the byte, unregisters the descriptor and marks dirty |
//! | [`FD_STUCK`] | the pipe with a byte in it that nothing reads; the first callback is recorded and no other |
//!
//! The rest are edits, as the plugin's own window would make them ([`edits`]): VST 3 from the main thread, through the
//! component handler, the controller's value set first; CLAP as events in the output of the block that brought the
//! trigger ([`EDIT_GROUP`], [`EDIT_GROUP_VALUES`] and [`OPEN_EDITOR`] have no CLAP call).
//!
//! | trigger | what is edited |
//! |---|---|
//! | [`EDIT_GESTURE`] | a gesture on `Gain` with two values |
//! | [`EDIT_OPEN`] | a gesture on `Gain` begins, with a value |
//! | [`EDIT_END`] | the gesture on `Gain` ends |
//! | [`EDIT_AGAIN`] | the gesture on `Gain` ends, and another begins, with a value |
//! | [`EDIT_LONE`] | a value of `Gain` with no gesture |
//! | [`EDIT_TWICE`] | two gestures on `Gain`; in VST 3 also at a set of `Mode` |
//! | [`EDIT_INTERLEAVED`] | gestures on `Tone` and `Gain`, one inside the other |
//! | [`EDIT_MIXED`] | a value with no gesture, a gesture, and another value with none, all of `Gain` |
//! | [`EDIT_HIDDEN`] | values with no gesture of `Hidden` and `Meter` |
//! | [`EDIT_UNDECLARED`] | a gesture on a parameter the plugin does not declare |
//! | [`EDIT_GROUP`] | two gestures in one group |
//! | [`EDIT_GROUP_VALUES`] | two values with no gesture in one group |
//! | [`OPEN_EDITOR`] | `requestOpenEditor`, twice |
//! | [`EDIT_ECHO`] | nothing now; from then on VST 3's `setParamNormalized` performs the value it is given |
//! | [`EDIT_AT_ACTIVATION`] | from `setActive(true)`: as [`EDIT_GESTURE`] (VST 3) |
//! | [`VALUES_AT_TRACK`] | when told the track (`track_info.changed`, `setChannelContextInfos`): `Gain` becomes 0.25, then as [`VALUES`] |
//! | [`EDIT_AT_TRACK`] | when told the track, CLAP asks for a flush, which gives [`EDIT_LONE`]; VST 3 after 20 ms: as [`EDIT_LONE`] |
//! | [`EDIT_AT_FLUSH`] | CLAP asks for a flush, and each flush of no events gives [`EDIT_GESTURE`]; VST 3 as [`EDIT_GESTURE`] |
//! | [`EDIT_THEN_VALUES`] | as [`EDIT_LONE`] (CLAP: from a flush it asks for); when told the track, as [`VALUES_AT_TRACK`] |
//! | [`VALUES_AT_FLUSH`] | CLAP asks for a flush, also when told the track, and in each flush of no events `Gain` becomes 0.25, then as [`VALUES`]; VST 3 nothing |
//! | [`EDIT_AT_SET`] | nothing at a restore; then, each time the host sets `Mode` (VST 3's `setParamNormalized`, the Audio Unit's parameter): as [`EDIT_LONE`] |

use super::spec::{GAIN, HIDDEN, METER, TONE};

pub(crate) const RESTART: u8 = 1;
pub(crate) const LATENCY: u8 = 2;
pub(crate) const AUDIO_PORTS: u8 = 3;
pub(crate) const NOTE_PORTS: u8 = 4;
pub(crate) const RELOAD: u8 = 5;
pub(crate) const AUDIO_NAMES: u8 = 6;
pub(crate) const NOTE_NAMES: u8 = 7;
pub(crate) const VALUES: u8 = 8;
pub(crate) const TEXT: u8 = 9;
pub(crate) const INFO: u8 = 10;
pub(crate) const ALL_PARAMS: u8 = 11;
pub(crate) const TAIL: u8 = 12;
pub(crate) const DIRTY: u8 = 13;
pub(crate) const PROCESS: u8 = 14;
pub(crate) const CALLBACK: u8 = 15;
pub(crate) const CALLBACK_AGAIN: u8 = 16;
pub(crate) const EVERYTHING: u8 = 17;
pub(crate) const TWICE: u8 = 18;
pub(crate) const MISUSE: u8 = 19;
pub(crate) const FLOOD: u8 = 20;
pub(crate) const AT_ACTIVATION: u8 = 21;
pub(crate) const REMAP: u8 = 22;
pub(crate) const REMAP_AT_ACTIVATION: u8 = 23;
pub(crate) const EDIT_GESTURE: u8 = 24;
pub(crate) const EDIT_OPEN: u8 = 25;
pub(crate) const EDIT_END: u8 = 26;
pub(crate) const EDIT_AGAIN: u8 = 27;
pub(crate) const EDIT_LONE: u8 = 28;
pub(crate) const EDIT_TWICE: u8 = 29;
pub(crate) const EDIT_INTERLEAVED: u8 = 30;
pub(crate) const EDIT_MIXED: u8 = 31;
pub(crate) const EDIT_HIDDEN: u8 = 32;
pub(crate) const EDIT_UNDECLARED: u8 = 33;
pub(crate) const EDIT_GROUP: u8 = 34;
pub(crate) const EDIT_GROUP_VALUES: u8 = 35;
pub(crate) const OPEN_EDITOR: u8 = 36;
pub(crate) const EDIT_ECHO: u8 = 37;
pub(crate) const EDIT_AT_ACTIVATION: u8 = 38;
pub(crate) const NO_COMPONENT_STATE: u8 = 39;
pub(crate) const NO_CONTROLLER_STATE: u8 = 40;
pub(crate) const REFUSE_SAVE: u8 = 41;
pub(crate) const REFUSE_CONTROLLER_SAVE: u8 = 42;
pub(crate) const REFUSE_LOAD: u8 = 43;
pub(crate) const REFUSE_CONTROLLER_LOAD: u8 = 44;
pub(crate) const NO_STATE_EXTENSION: u8 = 45;
pub(crate) const FLUSH: u8 = 46;
pub(crate) const REFUSE_FLUSH: u8 = 47;
pub(crate) const REFUSE_STOP: u8 = 48;
pub(crate) const EDITOR_RESIZE: u8 = 50;
pub(crate) const EDITOR_RESIZE_THREAD: u8 = 51;
pub(crate) const EDITOR_SHOW_THREAD: u8 = 52;
pub(crate) const EDITOR_HIDE: u8 = 53;
pub(crate) const EDITOR_CLOSED: u8 = 54;
pub(crate) const EDITOR_LOST: u8 = 55;
pub(crate) const EDITOR_OVERFLOW: u8 = 56;
pub(crate) const EDITOR_NEGATIVE: u8 = 57;
pub(crate) const EDITOR_REFUSE_PARENT: u8 = 58;
pub(crate) const EDITOR_REFUSE_SHOW: u8 = 59;
pub(crate) const EDITOR_REFUSE_SCALE: u8 = 60;
pub(crate) const NO_EDITOR: u8 = 61;
pub(crate) const EDITOR_OTHER_SYSTEM: u8 = 62;
pub(crate) const TIMER: u8 = 63;
pub(crate) const SECOND_TIMER: u8 = 64;
pub(crate) const TIMER_KILLER: u8 = 65;
pub(crate) const TIMERS_OFF: u8 = 66;
pub(crate) const FDS: u8 = 67;
pub(crate) const FDS_OFF: u8 = 68;
pub(crate) const FRAME_RUN_LOOP: u8 = 69;
pub(crate) const EXTRA_FLAGS: u8 = 70;
pub(crate) const SURROUND_AUX: u8 = 71;
pub(crate) const AMBISONIC_AUX: u8 = 72;
pub(crate) const HARD_REALTIME: u8 = 73;
pub(crate) const REFUSE_SET: u8 = 74;
pub(crate) const TIMER_DIRTY: u8 = 75;
pub(crate) const FD_LATER: u8 = 76;
pub(crate) const FD_STUCK: u8 = 77;
pub(crate) const EDITOR_MODAL: u8 = 78;
pub(crate) const REFUSE_PORTS: u8 = 79;
pub(crate) const EDITOR_SCALE_LATE: u8 = 80;
pub(crate) const EDITOR_X_ERROR: u8 = 81;
pub(crate) const STATUS_CONTINUE_IF_NOT_QUIET: u8 = 82;
pub(crate) const STATUS_TAIL: u8 = 83;
pub(crate) const STATUS_SLEEP: u8 = 84;
pub(crate) const NO_TRACK: u8 = 85;
pub(crate) const PITCH_NAMES: u8 = 86;
pub(crate) const BUS_UNITS: u8 = 87;
pub(crate) const NO_PITCH_NAMES: u8 = 88;
pub(crate) const PROGRAM_PARAM: u8 = 89;
pub(crate) const NO_STATE_CONTEXT: u8 = 90;
pub(crate) const HUGE_PROGRAM_LIST: u8 = 91;
pub(crate) const NO_PRESET_LOAD: u8 = 92;
pub(crate) const CLEAR: u8 = 93;
pub(crate) const CLEAR_MANY: u8 = 94;
pub(crate) const CLEAR_MORE: u8 = 95;
pub(crate) const MENU: u8 = 96;
pub(crate) const MENU_GLOBAL: u8 = 97;
pub(crate) const MENU_TWICE: u8 = 98;
pub(crate) const PROGRAM_UNREADABLE: u8 = 99;
pub(crate) const EDITOR_GROWS: u8 = 102;
pub(crate) const PORT_CONFIGS: u8 = 103;
pub(crate) const PORT_CONFIGS_WITHOUT_INFO: u8 = 104;
pub(crate) const PORT_CONFIGS_UNREADABLE: u8 = 105;
pub(crate) const CONTROL_PAGES: u8 = 108;
pub(crate) const NO_CONTROL_PAGES: u8 = 109;
pub(crate) const CONTROL_PAGES_UNREADABLE: u8 = 110;
pub(crate) const CONTROL_PAGE_TEMPLATES: u8 = 111;
pub(crate) const QUICK_CONTROLS: u8 = 112;
pub(crate) const NO_INDICATION: u8 = 113;
pub(crate) const REFUSE_AUTOMATION: u8 = 114;
/// Audio Unit: each render answers that the unit is invalidated.
#[cfg_attr(
    not(target_os = "macos"),
    expect(dead_code, reason = "the Audio Unit's alone")
)]
pub(crate) const INVALIDATE: u8 = 106;
/// An Audio Unit's view, made with this, does not follow its window's size.
#[cfg_attr(
    not(target_os = "macos"),
    expect(dead_code, reason = "the Audio Unit's alone")
)]
pub(crate) const EDITOR_FIXED: u8 = 107;
/// An Audio Unit that cannot be bypassed: it keeps no value of `shouldBypassEffect`.
#[cfg_attr(
    not(target_os = "macos"),
    expect(dead_code, reason = "the Audio Unit's alone")
)]
pub(crate) const NO_BYPASS: u8 = 120;
/// An Audio Unit of two MIDI cables that refuses every message on the second.
#[cfg_attr(
    not(target_os = "macos"),
    expect(dead_code, reason = "the Audio Unit's alone")
)]
pub(crate) const REFUSE_CABLE: u8 = 121;

/// One thing a plugin's own window does. A value is normalized.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Edit {
    Begin(u32),
    Value(u32, f64),
    End(u32),
    StartGroup,
    FinishGroup,
    OpenEditor,
}

/// What the trigger `told` edits, in order.
pub(crate) fn edits(told: u8) -> &'static [Edit] {
    use Edit::{Begin, End, FinishGroup, OpenEditor, StartGroup, Value};
    match told {
        EDIT_GESTURE | EDIT_AT_ACTIVATION | EDIT_AT_FLUSH => {
            &[Begin(GAIN), Value(GAIN, 0.25), Value(GAIN, 0.5), End(GAIN)]
        }
        EDIT_OPEN => &[Begin(GAIN), Value(GAIN, 0.75)],
        EDIT_END => &[End(GAIN)],
        EDIT_AGAIN => &[End(GAIN), Begin(GAIN), Value(GAIN, 0.125)],
        EDIT_LONE | EDIT_THEN_VALUES | EDIT_AT_SET => &[Value(GAIN, 0.125)],
        EDIT_TWICE => &[
            Begin(GAIN),
            Value(GAIN, 0.25),
            End(GAIN),
            Begin(GAIN),
            Value(GAIN, 0.5),
            End(GAIN),
        ],
        EDIT_INTERLEAVED => &[
            Begin(TONE),
            Begin(GAIN),
            Value(TONE, 0.25),
            Value(GAIN, 0.75),
            End(GAIN),
            End(TONE),
        ],
        EDIT_MIXED => &[
            Value(GAIN, 0.125),
            Begin(GAIN),
            Value(GAIN, 0.25),
            End(GAIN),
            Value(GAIN, 0.5),
        ],
        EDIT_HIDDEN => &[Value(HIDDEN, 1.0), Value(METER, 0.5)],
        EDIT_UNDECLARED => &[Begin(99), Value(99, 0.5), End(99)],
        EDIT_GROUP => &[
            StartGroup,
            Begin(GAIN),
            Value(GAIN, 0.25),
            End(GAIN),
            Begin(TONE),
            Value(TONE, 0.75),
            End(TONE),
            FinishGroup,
        ],
        EDIT_GROUP_VALUES => &[
            StartGroup,
            Value(GAIN, 0.25),
            Value(TONE, 0.75),
            FinishGroup,
        ],
        OPEN_EDITOR => &[OpenEditor, OpenEditor],
        _ => &[],
    }
}

/// Whether `told` is told at a time of its own, not when its state is restored.
pub(crate) fn at_activation(told: u8) -> bool {
    matches!(
        told,
        AT_ACTIVATION | REMAP_AT_ACTIVATION | EDIT_AT_ACTIVATION | EDIT_AT_SET
    )
}

pub(crate) const EDIT_AT_FLUSH: u8 = 100;
pub(crate) const VALUES_AT_TRACK: u8 = 101;
pub(crate) const EDIT_AT_TRACK: u8 = 102;
pub(crate) const EDIT_THEN_VALUES: u8 = 115;
pub(crate) const REFUSE_GAIN_SET: u8 = 116;
pub(crate) const EDIT_AT_SET: u8 = 122;
pub(crate) const VALUES_AT_FLUSH: u8 = 123;
/// `Tone` is then a knob like a plugin's quality or lookahead: away from its default the plugin reports
/// [`LATENCY_STEP`] frames more than its script says, and turning it there or back asks to be restarted (CLAP: `request_restart`, then
/// `latency.changed` from `activate`; VST 3: `kLatencyChanged` from `setParamNormalized`).
pub(crate) const LATENCY_KNOB: u8 = 124;
/// The frames [`LATENCY_KNOB`] adds.
pub(crate) const LATENCY_STEP: u32 = 64;
/// In one call: the audio ports changed, and the plugin asks to be restarted.
pub(crate) const PORTS_AND_RESTART: u8 = 125;
/// When told the track, as [`VALUES`] with nothing changed. The first time `Gain` is asked for after a block or
/// the host's set gave it a value, it still reads what it was before.
pub(crate) const STALE_GAIN: u8 = 126;
/// When told the track, `Gain` is [`OWN_GAIN_AT`], then as [`VALUES`], and whatever a block or the host's set
/// gives `Gain` from then on, the plugin makes that of it.
pub(crate) const OWN_GAIN: u8 = 127;
/// The normalized value [`OWN_GAIN`] makes of `Gain`.
pub(crate) const OWN_GAIN_AT: f64 = 0.125;

/// More commands than either binding's queue holds.
pub(crate) const FLOOD_COMMANDS: u32 = 300;

/// What [`EVERYTHING`] tells, last of the host's order first.
pub(crate) const EVERY: [u8; 11] = [
    PROCESS,
    DIRTY,
    TAIL,
    INFO,
    VALUES,
    AUDIO_NAMES,
    AUDIO_PORTS,
    LATENCY,
    RELOAD,
    NOTE_PORTS,
    RESTART,
];
