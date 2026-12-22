//! What the plugin tells its host, and when: the value of the `Script` parameter (`0..=255`, the normalized value
//! times 255) names one thing.
//!
//! It is told when the value arrives on the main thread (a state restored into the plugin), and, for the CLAP calls a
//! plugin may make from `process`, when it arrives there.
//! [`AT_ACTIVATION`] and [`REMAP_AT_ACTIVATION`] are told when the plugin is activated instead. A cue a format has no call for tells nothing.
//!
//! | cue | CLAP | VST 3 |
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
//! | [`PROCESS`] | `request_process` | |
//! | [`CALLBACK`] | `request_callback`; `on_main_thread` then calls `mark_dirty` | |
//! | [`CALLBACK_AGAIN`] | `request_callback`, and again from each `on_main_thread` | |
//! | [`EVERYTHING`] | all of the above but the callbacks and `ALL_PARAMS`, last first | likewise |
//! | [`TWICE`] | `mark_dirty` and `params.rescan(VALUES)`, each twice | likewise |
//! | [`MISUSE`] | `params.clear` from a thread of its own | `setDirty` from a thread of its own |
//! | [`FLOOD`] | [`FLOOD_COMMANDS`] calls of `params.clear` | as many of `requestOpenEditor` |
//! | [`AT_ACTIVATION`] | from `activate`: latency, tail, restart, values, dirty; from `apply_configuration`: ports | from `setActive(true)`, the controller: latency, restart, values, dirty |
//! | [`REMAP`] | | the MIDI mapping becomes `spec::remapped`, then `kMidiCCAssignmentChanged` |
//! | [`REMAP_AT_ACTIVATION`] | | from `setActive(true)`: as [`REMAP`] |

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

/// Whether `told` is told when the plugin is activated, not when its state is restored.
pub(crate) fn at_activation(told: u8) -> bool {
    matches!(told, AT_ACTIVATION | REMAP_AT_ACTIVATION)
}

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
