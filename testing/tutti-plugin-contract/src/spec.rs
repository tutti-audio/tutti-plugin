//! The figures the cases expect, written from the specs and the test plugin's documented behaviour; nothing here is
//! read from the plugin. A figure that differs by format has one value per format.

use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_midi1::channel_voice::NoteNumber;
use tutti_plugin_db::{AuId, ClapId, ClassUid, PluginId};
use tutti_plugin_types::{
    AudioPort, ControlPage, ControlPageId, ErrorKind, EventPort, Expression, Layout, OutEvent,
    OutNoteId, ParamFlags, ParamId, PortConfig, PortConfigId, PortRole, Ports, ProcessStatus,
};
use tutti_shared_plugin::transcript::Kind;
use tutti_units::{Amplitude, Normalized, Pan, Semitones};

use crate::Format;
use crate::harness::Gap;

/// The CLAP id of the test plugin.
pub const CLAP_ID: &str = "tutti.shared";
/// A CLAP id the test plugin does not have.
pub const CLAP_UNKNOWN: &str = "tutti.shared.nope";

/// The class id of the test plugin's effect (the "Audio Module Class"), as sixteen bytes in memory order.
pub const VST3_COMPONENT: [u8; 16] = *b"tutti-shared-cmp";
/// The class id of the test plugin's separate controller class.
pub const VST3_CONTROLLER: [u8; 16] = *b"tutti-shared-ctl";
/// A class id the test plugin's factory does not list.
pub const VST3_UNKNOWN: [u8; 16] = *b"tutti-shared-nop";

/// The persisted id of the single-component instrument of the VST 3 test plugin (`tutti-vst3-test-plugin`), in the
/// printed order, which is the same on every OS.
pub const SINGLE_COMPONENT: [u8; 16] = *b"TUTTIVT3TESTINST";

/// The VST 3 class the test plugin replaces, in the printed order, one of its parameters, and the test plugin's own that
/// takes over from it.
pub const REPLACED: ([u8; 16], u32, u32) = (*b"tutti-older-plug", 900, id::GAIN);
/// What the edit controller of that instrument saves as its state, whatever it was given.
pub const SINGLE_CONTROLLER_STATE: [u8; 4] = 0xC0FF_EE01_u32.to_le_bytes();

/// The persisted id of a class whose `TUID` holds `bytes`: the 32 digits Steinberg prints, which on Windows (where
/// the first three fields of a `TUID` are little-endian integers) is not the memory order.
pub fn class_uid(bytes: [u8; 16]) -> ClassUid {
    let mut printed = bytes;
    if cfg!(windows) {
        printed[..4].reverse();
        printed[4..6].reverse();
        printed[6..8].reverse();
    }
    ClassUid::from(printed)
}

/// What the plugin hears of a host of version `version`: VST 3 has no host version to tell.
pub fn host_version(format: Format, version: &str) -> &str {
    match format {
        Format::Clap => version,
        Format::Vst3 => "",
        Format::Au => "",
    }
}

/// `Gain` at `normalized` as the processor is given it: CLAP the plain value in dB of -12..=0, VST 3 the normalized
/// one.
pub fn gain_as_given(format: Format, normalized: f64) -> f64 {
    match format {
        Format::Clap => -12.0 + 12.0 * normalized,
        Format::Vst3 => normalized,
        Format::Au => -12.0 + 12.0 * normalized,
    }
}

/// Whether reading the ports passes the plugin's bind point: CLAP's audio ports are one of the "processing related
/// extensions" `ARACLAP.h` has a bind come before; `ARAVST3.h` names `setActive`, `setState`,
/// `getProcessContextRequirements` and the GUI, so VST 3's buses do not.
pub fn ports_pass_the_bind_point(format: Format) -> bool {
    match format {
        Format::Clap => true,
        Format::Vst3 => false,
        Format::Au => false,
    }
}

/// Whether asking for the editor, with no window opened, passes the bind point: VST 3 has no way to ask but to make
/// the view (`createView`), CLAP asks `is_api_supported`.
pub fn asking_for_the_editor_passes_the_bind_point(format: Format) -> bool {
    match format {
        Format::Clap => false,
        Format::Vst3 => true,
        Format::Au => false,
    }
}

/// How often the plugin reads the track when it is activated: CLAP's asks the host again, VST 3's was told and is told
/// no more.
pub fn track_reads_at_activation(format: Format) -> usize {
    match format {
        Format::Clap => 1,
        Format::Vst3 => 0,
        Format::Au => 0,
    }
}

/// How a track name of 256 bytes is answered: CLAP's `clap_track_info` holds 255 and a NUL, VST 3's attribute any
/// length.
pub fn long_track_name(format: Format) -> Option<ErrorKind> {
    match format {
        Format::Clap => Some(ErrorKind::InvalidInput),
        Format::Vst3 => None,
        Format::Au => None,
    }
}

/// A note's name, port, channel and key.
pub type Named<'a> = (&'a str, Option<u16>, Option<u16>, Option<u8>);

/// What the test plugin names. CLAP's list is its own. VST 3's drums are on channel 9 of the event input, and its root
/// unit, which no channel leads to, names a key for every one. Its unit of several programs, on channel 10, has no
/// program change parameter and is left out.
pub fn note_names(format: Format) -> [Named<'static>; 3] {
    match format {
        Format::Clap => [
            ("Kick", None, None, Some(36)),
            ("Snare", Some(0), Some(9), Some(38)),
            ("Any", None, None, None),
        ],
        Format::Vst3 => [
            ("Kick", Some(0), Some(9), Some(36)),
            ("Snare", Some(0), Some(9), Some(38)),
            ("Middle", None, None, Some(60)),
        ],
        Format::Au => unreachable!("Apple's interface has no note names"),
    }
}

/// The test plugin's control pages, without unused knobs at a page's end. CLAP alone says an id, a section and that a
/// page is for the preset; an Audio Unit has one page, with no name.
pub fn control_pages(format: Format) -> Vec<ControlPage> {
    let page = |name: &str, params: &[Option<u32>]| ControlPage {
        name: name.to_owned(),
        params: params.iter().map(|id| id.map(ParamId::new)).collect(),
        ..ControlPage::default()
    };
    if format == Format::Au {
        return vec![page("", &[Some(id::TONE), Some(id::GAIN)])];
    }
    let mut pages = vec![
        page("Levels & Tone", &[Some(id::GAIN), None, Some(id::TONE)]),
        page("Modes", &[Some(id::MODE)]),
    ];
    if format == Format::Clap {
        pages[0].id = Some(ControlPageId::new(7));
        pages[0].section = "Main".to_owned();
        pages[1].id = Some(ControlPageId::new(9));
        pages[1].section = "Voices".to_owned();
        pages[1].is_for_preset = true;
    }
    pages
}

/// What VST 3's unit of several programs names, on channel 10, with its first and its second program selected.
pub const PROGRAMS: [Named<'static>; 2] = [
    ("Tom", Some(0), Some(10), Some(40)),
    ("Conga", Some(0), Some(10), Some(40)),
];

/// What the CLAP test plugin's preset loading does: every preset it loads puts `Gain` at [`preset::GAIN`].
pub mod preset {
    /// `Gain` in the preset.
    pub const GAIN: f64 = 0.625;
    /// The key the plugin refuses, with [`OS_ERROR`] and [`MESSAGE`].
    pub const REFUSED: &str = "refuse";
    /// The `os_error` of the refusal.
    pub const OS_ERROR: i32 = 2;
    /// The message of the refusal.
    pub const MESSAGE: &str = "no such preset";
    /// The key at which the plugin first says it loaded and failed other presets, of the keys `first` and `second`.
    pub const MANY: &str = "many";
}

/// A program list's name, its parameter, and each program's name and value.
pub type Listed<'a> = (&'a str, u32, Vec<(&'a str, f64)>);

/// The one list VST 3's test plugin can be chosen from, once `Mode` is its unit's program change parameter: `Mode` has
/// three steps, so four programs, the value of step `i` being `i / 3` (`ToNormalized`).
pub fn program_list() -> Listed<'static> {
    let programs = vec![
        ("Toms", 0.0),
        ("Congas", 1.0 / 3.0),
        ("Bongos", 2.0 / 3.0),
        ("Timbales", 1.0),
    ];
    ("Programs", id::MODE, programs)
}

/// The parts of the test plugin's state: CLAP's one stream, VST 3's component and controller.
pub fn state_parts(format: Format) -> usize {
    match format {
        Format::Clap => 1,
        Format::Vst3 => 2,
        Format::Au => 1,
    }
}

/// The id of the test plugin in `format`.
pub fn plugin_id(format: Format) -> PluginId {
    match format {
        Format::Clap => clap_id(CLAP_ID),
        Format::Vst3 => PluginId::Vst3(class_uid(VST3_COMPONENT)),
        Format::Au => au_id(AU_SUBTYPE),
    }
}

/// An id of `format` that names no plugin of its library.
pub fn unknown_id(format: Format) -> PluginId {
    match format {
        Format::Clap => clap_id(CLAP_UNKNOWN),
        Format::Vst3 => PluginId::Vst3(class_uid(VST3_UNKNOWN)),
        Format::Au => au_id(AU_UNKNOWN),
    }
}

fn clap_id(text: &str) -> PluginId {
    PluginId::Clap(ClapId::new(text.to_owned()).expect("a usable CLAP id"))
}

/// The subtype of the test plugin's Audio Unit, a music effect of the manufacturer `Ttti`.
const AU_SUBTYPE: [u8; 4] = *b"shrd";
/// A subtype no Audio Unit of that manufacturer has.
const AU_UNKNOWN: [u8; 4] = *b"nope";

fn au_id(subtype: [u8; 4]) -> PluginId {
    PluginId::Au(AuId {
        kind: *b"aumf",
        subtype,
        manufacturer: *b"Ttti",
    })
}

/// The class a host must not load as a plugin: the test plugin's controller class. `None` where the format has no
/// separate controller.
pub fn controller_id(format: Format) -> Option<PluginId> {
    match format {
        Format::Clap => None,
        Format::Vst3 => Some(PluginId::Vst3(class_uid(VST3_CONTROLLER))),
        Format::Au => None,
    }
}

/// What the plugin recorded of a load, in the order the host's calls arrived: CLAP's `init`; VST 3's
/// `IPluginBase::initialize` of the component. A load activates nothing, so no `Activate` or `Setup` follows.
pub fn load_records(format: Format) -> &'static [Kind] {
    match format {
        Format::Clap => &[Kind::Init],
        Format::Vst3 => &[Kind::Init, Kind::Connect],
        Format::Au => &[Kind::Init],
    }
}

/// The cases `format` cannot pass, each with the text its failure must carry. `gaps = N` in a format's test is this
/// list's length and only shrinks.
pub fn gaps(format: Format) -> &'static [Gap] {
    match format {
        Format::Clap => &[],
        Format::Vst3 => &[],
        Format::Au => &[],
    }
}

/// The three SysEx messages a block of the `Emit` mode writes, in order: 3, 8 and 3 bytes.
pub const OUT_SYSEX: [&[u8]; 3] = [
    &[0xF0, 0x7D, 0xF7],
    &[0xF0, 0x7D, 1, 2, 3, 4, 5, 0xF7],
    &[0xF0, 0x7E, 0xF7],
];

/// The offsets [`OUT_SYSEX`] are written at.
pub fn out_sysex_offsets(format: Format) -> [usize; 3] {
    match format {
        Format::Clap => [1, 2, 3],
        Format::Vst3 => [3, 3, 3],
        Format::Au => [1, 2, 3],
    }
}

/// The note expressions a block of the `Emit` mode writes at offset 2, as the headers' ranges read them: CLAP's seven,
/// each in its own unit but the pan of 0 to 1, and a tuning for every channel and key of the id 7; VST 3's six shared
/// types, normalized (`ivstnoteexpression.h`: a volume of 0.25 is 0 dB, a pan of 0.5 the centre, a tuning
/// `240 * (value - 0.5)` semitones), of the id -1000.
///
/// # Panics
///
/// Never: every value is in its type's range.
pub fn out_expressions(format: Format) -> Vec<OutEvent<'static>> {
    let (brightness, volume, pan, tuning) = (
        Expression::Brightness(normalized(0.5)),
        Expression::Volume(Amplitude::new(2.0).expect("an amplitude")),
        Expression::Pan(Pan::new(-0.5).expect("a pan")),
        Expression::Tuning(Semitones::new(15.0)),
    );
    let (vibrato, expression) = (
        Expression::Vibrato(normalized(0.25)),
        Expression::Expression(normalized(0.75)),
    );
    let (channel, key, id, list) = match format {
        // Registered per-note controllers 7, 10, 11 and 74, poly pressure and the per-note bend of MIDI 2.0
        // (M2-104), as `tutti-plugin-ump` documents their events, on the note of key 60 that sounds, whose id is the
        // host's to give.
        Format::Au => (
            Some(1),
            NoteNumber::new(60),
            OutNoteId::new(0),
            vec![
                Expression::Volume(Amplitude::new(0.25).expect("an amplitude")),
                pan,
                Expression::Expression(normalized(0.75)),
                brightness,
                Expression::Pressure(normalized(0.125)),
                Expression::Tuning(Semitones::new(24.0)),
            ],
        ),
        Format::Clap => (
            Some(1),
            NoteNumber::new(60),
            None,
            vec![
                brightness,
                volume,
                pan,
                vibrato,
                expression,
                Expression::Pressure(normalized(0.125)),
            ],
        ),
        Format::Vst3 => (
            None,
            None,
            OutNoteId::new(-1000),
            vec![
                Expression::Volume(Amplitude::new(1.0).expect("an amplitude")),
                pan,
                tuning,
                vibrato,
                expression,
                brightness,
            ],
        ),
    };
    let on = |channel, key, id, expression| OutEvent::NoteExpression {
        port: 0,
        channel,
        key,
        id,
        expression,
    };
    let mut events: Vec<_> = list.into_iter().map(|e| on(channel, key, id, e)).collect();
    if format == Format::Clap {
        events.push(on(None, None, OutNoteId::new(7), tuning));
    }
    events
}

fn normalized(value: f64) -> Normalized {
    Normalized::new(value).expect("a normalized value")
}

/// What a block answers after each value of the `Script` parameter, 0 for none: CLAP's four answers
/// (`process.h`); VST 3 and Audio Units have none, and their answer follows the tail, which here ends.
pub fn statuses(format: Format) -> [(u8, ProcessStatus); 4] {
    let clap = [
        (0, ProcessStatus::Continue),
        (
            trigger::STATUS_CONTINUE_IF_NOT_QUIET,
            ProcessStatus::ContinueIfNotQuiet,
        ),
        (trigger::STATUS_TAIL, ProcessStatus::Tail),
        (trigger::STATUS_SLEEP, ProcessStatus::Sleep),
    ];
    match format {
        Format::Clap => clap,
        Format::Vst3 => clap.map(|(told, _)| (told, ProcessStatus::Tail)),
        Format::Au => clap.map(|(told, _)| (told, ProcessStatus::Tail)),
    }
}

/// The script word's bits, as the test plugin documents them: what the plugin declares of itself changes with them.
pub mod script {
    /// `Mode` is declared unreadable: CLAP a step span of 3.5, VST 3 a negative step count.
    pub const MALFORMED_PARAM: u32 = 1 << 7;
    /// The aux input declares 3 channels in a layout no named map holds.
    pub const ODD_AUX: u32 = 1 << 8;
    /// The aux input cannot be read: CLAP gives it `CLAP_INVALID_ID`, VST 3 refuses its bus info.
    pub const BAD_AUX: u32 = 1 << 9;
    /// CLAP: the aux input declares no port type.
    pub const UNTYPED_AUX: u32 = 1 << 10;
    /// VST 3: the plain conversions of a stepped parameter are the identity.
    pub const IDENTITY_PLAIN: u32 = 1 << 11;
    /// The render mode `Delay`, which reports the latency [`LATENCY`](super::LATENCY).
    pub const DELAY: u32 = 1;
    /// The render mode `Silent`, which writes no output sample.
    pub const SILENT: u32 = 4;
    /// CLAP: the render mode `MidiNotes`, whose blocks send notes as MIDI messages.
    pub const MIDI_NOTES: u32 = 7;
    /// The render mode `Echo`, whose blocks give each note on and off they are given back an
    /// octave up.
    pub const ECHO: u32 = 9;
    /// The tail is infinite.
    pub const INFINITE_TAIL: u32 = 1 << 4;
    /// The tail is finite and 61 seconds at 48 kHz.
    pub const PAST_CAP_TAIL: u32 = 2 << 4;
    /// An instrument that reports a tail of 0 and still has a release: in the render mode
    /// [`NOTES`], the output fades to silence over [`RELEASE_FRAMES`](super::RELEASE_FRAMES) after
    /// the last key goes up.
    pub const RELEASE_TAIL: u32 = 3 << 4;
    /// `activate` (CLAP) and `setActive(true)` (VST 3) are refused.
    pub const REFUSE_ACTIVATE: u32 = 1 << 6;
    /// The plugin does not take 64-bit samples.
    pub const NO_F64: u32 = 1 << 12;
    /// VST 3: `setActive(false)` is refused.
    pub const REFUSE_DEACTIVATE: u32 = 1 << 13;
    /// A request for another layout is refused.
    pub const REFUSE_LAYOUT: u32 = 1 << 14;
    /// A request for another layout is answered yes and nothing changes.
    pub const IGNORE_LAYOUT: u32 = 1 << 15;
    /// CLAP: the plugin has no `configurable-audio-ports` extension.
    pub const FIXED_LAYOUT: u32 = 1 << 16;
    /// VST 3: the aux input declares no channels and its current arrangement is empty.
    pub const EMPTY_AUX: u32 = 1 << 17;
    /// The plugin fails each block.
    pub const REFUSE_PROCESS: u32 = 1 << 18;
    /// CLAP: each block asks the host for a main-thread call.
    pub const CALL_HOST: u32 = 1 << 19;
    /// Each block writes three changes of one parameter.
    pub const EMIT_OUTPUT: u32 = 1 << 20;
    /// CLAP: the aux input does not take 64-bit audio.
    pub const AUX_NO_F64: u32 = 1 << 21;
    /// CLAP: the plugin refuses the offline render mode.
    pub const REFUSE_OFFLINE: u32 = 1 << 22;
    /// CLAP: the plugin logs [`LAST_MESSAGE`](super::LAST_MESSAGE) as it is destroyed.
    pub const LOG_AT_DESTROY: u32 = 1 << 23;
    /// The render mode `Halve`, which gives half the main input.
    pub const HALVE: u32 = 5;
    /// The render mode `Level`: every output sample is the `Gain` in effect there, in dB.
    pub const LEVEL: u32 = 2;
    /// `Gain` reports 1.5 normalized, past its range.
    pub const HIGH_VALUE: u32 = 1 << 24;
    /// `Gain` reports NaN.
    pub const NAN_VALUE: u32 = 1 << 25;
    /// `Tone`'s text and, in VST 3, its plain value at 0.5 are read as 40000, past its range.
    pub const WILD_TONE: u32 = 1 << 26;
    /// CLAP: `Hidden` is declared from 0.5 to 0.5.
    pub const FLAT_HIDDEN: u32 = 1 << 27;
    /// VST 3: the plugin does not take 32-bit samples. The bit CLAP reads as [`FLAT_HIDDEN`].
    pub const NO_F32: u32 = 1 << 27;
    /// `Gain` is not automatable.
    pub const MANUAL_GAIN: u32 = 1 << 28;
    /// The render mode `Notes`: every output sample is the highest key down there, plus 1000 a channel, or 0.
    pub const NOTES: u32 = 3;
    /// The render mode `Emit`: no audio, and each block writes the output events and values the test plugin lists.
    pub const EMIT: u32 = 6;
    /// CLAP: each block ends every note it was told to start.
    pub const END_NOTES: u32 = 1 << 29;
    /// CLAP: the note input port takes MIDI alone.
    pub const MIDI_NOTES_ONLY: u32 = 1 << 30;
    /// VST 3: the plugin has a second note input.
    pub const SECOND_NOTE_INPUT: u32 = 1 << 31;
}

/// The test plugin's context menu, as `outline` writes one, and where it asks for it.
pub(crate) mod menu {
    use tutti_plugin_types::MenuItem;

    use crate::Format;

    pub(crate) const AT: (i32, i32) = (30, 40);

    /// The menu about a parameter, or with `global` about the whole plugin.
    pub(crate) fn items(format: Format, global: bool) -> Vec<String> {
        // VST 3 has no titles, marks only what is on, and cannot say a submenu is disabled.
        let clap = format == Format::Clap;
        let title = if global {
            "title Plugin"
        } else {
            "title Param"
        };
        let off = if clap { "Off [ ]" } else { "Off" };
        let locked = if clap { "Locked > (off)" } else { "Locked >" };
        let inside = if clap { "  Inside (off)" } else { "  Inside" };
        clap.then_some(title)
            .into_iter()
            .chain([
                "First",
                "On [x]",
                off,
                "Disabled (off)",
                "---",
                "More >",
                "  Inner",
                "  Deeper >",
                "    Again",
                locked,
                inside,
                "Close",
                "Open >",
                "  Last",
                "  ---",
            ])
            .map(String::from)
            .collect()
    }

    /// One line for each item, a submenu's indented under it.
    pub(crate) fn outline(items: &[MenuItem]) -> Vec<String> {
        let off = |enabled: bool| if enabled { "" } else { " (off)" };
        let mut lines = Vec::new();
        for item in items {
            match item {
                MenuItem::Entry {
                    label,
                    enabled,
                    checked,
                    ..
                } => {
                    let mark = match checked {
                        Some(true) => " [x]",
                        Some(false) => " [ ]",
                        None => "",
                    };
                    lines.push(format!("{label}{mark}{}", off(*enabled)));
                }
                MenuItem::Separator => lines.push("---".to_owned()),
                MenuItem::Title { label, .. } => lines.push(format!("title {label}")),
                MenuItem::Submenu {
                    label,
                    enabled,
                    items,
                } => {
                    lines.push(format!("{label} >{}", off(*enabled)));
                    lines.extend(outline(items).iter().map(|line| format!("  {line}")));
                }
                other => lines.push(format!("{other:?}")),
            }
        }
        lines
    }
}

/// The values of the test plugin's `Script` parameter that make it tell its host something, as the test plugin
/// documents them.
pub mod trigger {
    /// VST 3: the controller refuses a value of `Gain` above 0.5.
    pub const REFUSE_GAIN_SET: u8 = 116;
    /// Audio Unit: each render answers that the unit is invalidated.
    pub const INVALIDATE: u8 = 106;
    /// Audio Unit: the unit cannot be bypassed.
    pub const NO_BYPASS: u8 = 120;
    /// Audio Unit: the unit has two MIDI cables, and refuses every message on the second.
    pub const REFUSE_CABLE: u8 = 121;
    /// CLAP: `process` answers `CLAP_PROCESS_CONTINUE_IF_NOT_QUIET` from then on.
    pub const STATUS_CONTINUE_IF_NOT_QUIET: u8 = 82;
    /// CLAP: `process` answers `CLAP_PROCESS_TAIL` from then on.
    pub const STATUS_TAIL: u8 = 83;
    /// CLAP: `process` answers `CLAP_PROCESS_SLEEP` from then on.
    pub const STATUS_SLEEP: u8 = 84;

    /// `Mode` is also flagged bypass, enum and periodic.
    pub const EXTRA_FLAGS: u8 = 70;
    /// The aux input is a 5.1 surround port.
    pub const SURROUND_AUX: u8 = 71;
    /// The aux input is a first-order ambiX port.
    pub const AMBISONIC_AUX: u8 = 72;
    /// CLAP: the plugin must be processed in real time.
    pub const HARD_REALTIME: u8 = 73;
    /// CLAP: the plugin has `clap.audio-ports-config` and `clap.audio-ports-config-info`.
    pub const PORT_CONFIGS: u8 = 103;
    /// CLAP: the plugin has `clap.audio-ports-config` alone.
    pub const PORT_CONFIGS_WITHOUT_INFO: u8 = 104;
    /// CLAP: the plugin has `clap.audio-ports-config` alone, and counts one configuration more than it can give.
    pub const PORT_CONFIGS_UNREADABLE: u8 = 105;
    /// From then on every call to switch an audio port is refused (CLAP).
    pub const REFUSE_PORTS: u8 = 79;
    /// Registers a timer of the first period.
    pub const TIMER: u8 = 63;
    /// Registers a timer of the first period, whose third call marks the state dirty and unregisters it.
    pub const TIMER_DIRTY: u8 = 75;
    /// Registers an empty pipe and a timer that writes to it once; the pipe's callback unregisters it, leaving it
    /// readable, and marks the state dirty (unix).
    pub const FD_LATER: u8 = 76;
    /// Registers a pipe that is always readable, and records its first callback alone (unix).
    pub const FD_STUCK: u8 = 77;
    /// Registers a timer of the second period.
    pub const SECOND_TIMER: u8 = 64;
    /// Registers two timers of the first period; the first one's callback unregisters the second.
    pub const TIMER_KILLER: u8 = 65;
    /// Unregisters those timers.
    pub const TIMERS_OFF: u8 = 66;
    /// Registers two descriptors.
    pub const FDS: u8 = 67;
    /// Unregisters them.
    pub const FDS_OFF: u8 = 68;
    /// Registers a timer and a descriptor through the editor's frame (VST 3).
    pub const FRAME_RUN_LOOP: u8 = 69;
    /// A request for a flush (CLAP).
    pub const FLUSH: u8 = 46;
    /// From then on a `process` of no frames is refused (VST 3).
    pub const REFUSE_FLUSH: u8 = 47;
    /// From then on `setProcessing(false)` is refused (VST 3).
    pub const REFUSE_STOP: u8 = 48;
    /// A restart with no reason.
    pub const RESTART: u8 = 1;
    /// The latency changed.
    pub const LATENCY: u8 = 2;
    /// The audio ports changed.
    pub const AUDIO_PORTS: u8 = 3;
    /// The note ports changed.
    pub const NOTE_PORTS: u8 = 4;
    /// The component is to be reloaded (VST 3).
    pub const RELOAD: u8 = 5;
    /// Audio ports renamed.
    pub const AUDIO_NAMES: u8 = 6;
    /// Note ports renamed.
    pub const NOTE_NAMES: u8 = 7;
    /// Parameter values changed.
    pub const VALUES: u8 = 8;
    /// Parameter texts or titles changed.
    pub const TEXT: u8 = 9;
    /// Parameter info or ids changed.
    pub const INFO: u8 = 10;
    /// Everything of the parameters changed.
    pub const ALL_PARAMS: u8 = 11;
    /// The tail changed (CLAP).
    pub const TAIL: u8 = 12;
    /// The state is dirty.
    pub const DIRTY: u8 = 13;
    /// Processing is asked for (CLAP).
    pub const PROCESS: u8 = 14;
    /// A main-thread callback, which marks the state dirty (CLAP).
    pub const CALLBACK: u8 = 15;
    /// A callback that asks for another from inside it (CLAP).
    pub const CALLBACK_AGAIN: u8 = 16;
    /// All of the above but the callbacks, last first.
    pub const EVERYTHING: u8 = 17;
    /// A changed state and changed values, each twice.
    pub const TWICE: u8 = 18;
    /// A call from a thread of the plugin's own.
    pub const MISUSE: u8 = 19;
    /// More commands than the binding's queue holds.
    pub const FLOOD: u8 = 20;
    /// Told while the plugin is activated.
    pub const AT_ACTIVATION: u8 = 21;
    /// The MIDI mapping changed: controller 74 of channel 0 moves to `Tone`, 75 is new, for `Mode`, and nothing else
    /// is mapped (VST 3).
    pub const REMAP: u8 = 22;
    /// [`REMAP`] while the plugin is activated.
    pub const REMAP_AT_ACTIVATION: u8 = 23;
    /// Edits `Gain` as the plugin's window would: a gesture with the values 0.25 and 0.5.
    pub const EDIT_GESTURE: u8 = 24;
    /// [`EDIT_GESTURE`] from a flush the plugin asks for (CLAP); at once, as it, for VST 3.
    pub const EDIT_AT_FLUSH: u8 = 100;
    /// From the next track the plugin is given, `Gain` is 0.25 and the values changed.
    pub const VALUES_AT_TRACK: u8 = 101;
    /// CLAP: from the load, and from the next track the plugin is given, it asks for a flush, in
    /// which `Gain` is 0.25 and the values changed.
    pub const VALUES_AT_FLUSH: u8 = 123;
    /// `Tone` is then a knob like a plugin's quality or lookahead: away from its default the plugin reports
    /// [`LATENCY_STEP`] frames more than its script says, and turning it there or back asks to be restarted.
    pub const LATENCY_KNOB: u8 = 124;
    /// The frames [`LATENCY_KNOB`] adds.
    pub const LATENCY_STEP: u32 = 64;
    /// In one call: the audio ports changed, and the plugin asks to be restarted.
    pub const PORTS_AND_RESTART: u8 = 125;
    /// The track says the values changed, and `Gain` reads once what it was before the value it was
    /// last given.
    pub const STALE_GAIN: u8 = 126;
    /// From the next track, `Gain` is 0.125 and the values changed, and the plugin makes 0.125 of
    /// any `Gain` it is given.
    pub const OWN_GAIN: u8 = 127;
    /// From the next track the plugin is given, its user turns `Gain` to 0.125 (CLAP: in a flush the
    /// plugin asks for).
    pub const EDIT_AT_TRACK: u8 = 102;
    /// A gesture on `Gain` begins and performs 0.75.
    pub const EDIT_OPEN: u8 = 25;
    /// The gesture on `Gain` ends.
    pub const EDIT_END: u8 = 26;
    /// The gesture on `Gain` ends, and another begins and performs 0.125.
    pub const EDIT_AGAIN: u8 = 27;
    /// `Gain` is performed at 0.125 with no gesture.
    pub const EDIT_LONE: u8 = 28;
    /// Told when the host sets `Mode` on a running plugin.
    pub const EDIT_AT_SET: u8 = 122;
    /// Two gestures on `Gain`, at 0.25 and at 0.5.
    pub const EDIT_TWICE: u8 = 29;
    /// `Tone`'s gesture begins, then `Gain`'s; `Tone` is performed at 0.25 and `Gain` at 0.75; `Gain`'s ends first.
    pub const EDIT_INTERLEAVED: u8 = 30;
    /// `Gain` at 0.125 with no gesture, a gesture at 0.25, and 0.5 with no gesture.
    pub const EDIT_MIXED: u8 = 31;
    /// `Hidden` at 1 and `Meter` at 0.5 with no gesture.
    pub const EDIT_HIDDEN: u8 = 32;
    /// A gesture at 0.5 on a parameter the plugin does not declare.
    pub const EDIT_UNDECLARED: u8 = 33;
    /// A group of two gestures: `Gain` at 0.25, `Tone` at 0.75 (VST 3).
    pub const EDIT_GROUP: u8 = 34;
    /// A group of two values with no gesture: `Gain` at 0.25, `Tone` at 0.75 (VST 3).
    pub const EDIT_GROUP_VALUES: u8 = 35;
    /// Asks for the editor: twice in VST 3, once in CLAP.
    pub const OPEN_EDITOR: u8 = 36;
    /// From now on the controller performs each value the host sets (VST 3).
    pub const EDIT_ECHO: u8 = 37;
    /// [`EDIT_GESTURE`] while the plugin is activated (VST 3).
    pub const EDIT_AT_ACTIVATION: u8 = 38;

    /// From now on the component's state calls answer "not implemented" (VST 3).
    pub const NO_COMPONENT_STATE: u8 = 39;
    /// From now on the controller's state calls answer "not implemented" (VST 3).
    pub const NO_CONTROLLER_STATE: u8 = 40;
    /// From now on the plugin refuses to save: CLAP's `save`, VST 3's component `getState`.
    pub const REFUSE_SAVE: u8 = 41;
    /// From now on the controller refuses to save (VST 3).
    pub const REFUSE_CONTROLLER_SAVE: u8 = 42;
    /// From now on the plugin refuses a load: CLAP's `load`, VST 3's component `setState`.
    pub const REFUSE_LOAD: u8 = 43;
    /// From now on the controller refuses its own state (VST 3).
    pub const REFUSE_CONTROLLER_LOAD: u8 = 44;
    /// From now on the plugin has no `clap.state`.
    pub const NO_STATE_EXTENSION: u8 = 45;
    /// From now on the plugin has no `clap.track-info`.
    pub const NO_TRACK: u8 = 85;
    /// VST 3: as [`PROGRAM_PARAM`], with a list one longer than a host lists.
    pub const HUGE_PROGRAM_LIST: u8 = 91;
    /// VST 3: as [`PROGRAM_PARAM`], and `Mode`'s value reads NaN.
    pub const PROGRAM_UNREADABLE: u8 = 99;
    /// CLAP: the plugin has no `clap.preset-load`.
    pub const NO_PRESET_LOAD: u8 = 92;
    /// CLAP: `params.clear` of `Gain`'s automation, twice, of `Mode`'s modulation, of `Tone`'s automation and then
    /// its modulation, of all of `Meter`, of `Hidden` with a flag CLAP 1.2 has not, and of a parameter the plugin
    /// does not declare, as of one it has removed.
    pub const CLEAR: u8 = 93;
    /// CLAP: `params.clear` of all of each of the [`CLEARED`](super::CLEARED) undeclared parameters from 1000 on.
    pub const CLEAR_MANY: u8 = 94;
    /// CLAP: as [`CLEAR_MANY`], of as many parameters after those.
    pub const CLEAR_MORE: u8 = 95;
    /// The plugin renames its kick and says its note names changed.
    pub const PITCH_NAMES: u8 = 86;
    /// VST 3: the drums move to channel 11 of the event input, and the plugin says so.
    pub const BUS_UNITS: u8 = 87;
    /// CLAP: the plugin says that its control pages changed, and suggests page 7 and then page 9.
    pub const CONTROL_PAGES: u8 = 108;
    /// From now on the plugin has no control pages.
    pub const NO_CONTROL_PAGES: u8 = 109;
    /// From now on the plugin's control pages cannot be read: CLAP's `get` answers false, VST 3's XML is cut off.
    pub const CONTROL_PAGES_UNREADABLE: u8 = 110;
    /// VST 3: the control pages are made from a template.
    pub const CONTROL_PAGE_TEMPLATES: u8 = 111;
    /// VST 3: the control pages are for "Quick Controls 8 Cells" alone.
    pub const QUICK_CONTROLS: u8 = 112;
    /// From now on the plugin has no `clap.param-indication`.
    pub const NO_INDICATION: u8 = 113;
    /// VST 3: from now on `setAutomationState` answers `kResultFalse`.
    pub const REFUSE_AUTOMATION: u8 = 114;
    /// From now on the plugin has no `clap.note-name`.
    pub const NO_PITCH_NAMES: u8 = 88;
    /// VST 3: `Mode` becomes the program change parameter of the unit of several programs.
    pub const PROGRAM_PARAM: u8 = 89;
    /// From now on the plugin has no `clap.state-context`.
    pub const NO_STATE_CONTEXT: u8 = 90;
    /// The editor asks to be resized.
    pub const EDITOR_RESIZE: u8 = 50;
    /// The editor asks to be resized from a thread of its own.
    pub const EDITOR_RESIZE_THREAD: u8 = 51;
    /// The editor asks to be shown from a thread of its own (CLAP).
    pub const EDITOR_SHOW_THREAD: u8 = 52;
    /// The editor asks to be hidden (CLAP).
    pub const EDITOR_HIDE: u8 = 53;
    /// The editor says it was destroyed (CLAP).
    pub const EDITOR_CLOSED: u8 = 54;
    /// The editor says its window is lost, not destroyed (CLAP).
    pub const EDITOR_LOST: u8 = 55;
    /// From then on the editor gives a side past `i32::MAX`.
    pub const EDITOR_OVERFLOW: u8 = 56;
    /// From then on the editor gives a rect of negative width (VST 3).
    pub const EDITOR_NEGATIVE: u8 = 57;
    /// From then on the editor refuses its window.
    pub const EDITOR_REFUSE_PARENT: u8 = 58;
    /// From then on the editor is not shown (CLAP).
    pub const EDITOR_REFUSE_SHOW: u8 = 59;
    /// From then on the editor takes no scale.
    pub const EDITOR_REFUSE_SCALE: u8 = 60;
    /// From then on the editor takes no scale until it is in its window (VST 3).
    pub const EDITOR_SCALE_LATE: u8 = 80;
    /// From then on the editor makes an X11 error when it is given its window (Linux).
    pub const EDITOR_X_ERROR: u8 = 81;
    /// From then on the editor's size is its first one times the scale it is given, and it asks for no resize.
    pub const EDITOR_GROWS: u8 = 102;
    /// An Audio Unit's view, made with this, does not follow its window's size.
    pub const EDITOR_FIXED: u8 = 107;
    /// A loop of the editor's own on the main thread, which marks the state dirty once it runs and ends by itself
    /// (Windows, macOS).
    pub const EDITOR_MODAL: u8 = 78;
    /// From then on the plugin has no editor.
    pub const NO_EDITOR: u8 = 61;
    /// From then on the editor is for no window system of this platform.
    pub const EDITOR_OTHER_SYSTEM: u8 = 62;
    /// A context menu for `Gain`.
    pub const MENU: u8 = 96;
    /// A context menu about the whole plugin.
    pub const MENU_GLOBAL: u8 = 97;
    /// The menu about the whole plugin, then the one for `Gain`.
    pub const MENU_TWICE: u8 = 98;
}

/// The values the state cases restore, normalized and in id order: none but `Meter` and `Script` is its default.
/// `Meter` is read-only, so a restore leaves it at 0.
pub const STATE_VALUES: [f64; 6] = [0.25, 2.0 / 3.0, 0.0, 0.5, 0.0, 0.75];

/// What the host reads of `Tone` when the plugin's state holds it at `n`: VST 3 answers `n`, and CLAP declares the
/// plain range 20..=20000, so the plain value `20000 * 1000^(-n)` is read linearly in it.
pub fn read_tone(format: Format, n: f64) -> f64 {
    match format {
        Format::Clap => (20_000.0 * 1000.0_f64.powf(-n) - 20.0) / 19_980.0,
        Format::Vst3 => n,
        // The plain range is declared, as CLAP declares it.
        Format::Au => (20_000.0 * 1000.0_f64.powf(-n) - 20.0) / 19_980.0,
    }
}

/// The parameters each of [`trigger::CLEAR_MANY`] and [`trigger::CLEAR_MORE`] names.
pub const CLEARED: u32 = 200;

/// The commands of a flood that find the binding's queue of 256 full: it makes 300.
pub const FLOOD_LOST: u64 = 44;

/// An id the test plugin's MIDI mapping names that is no parameter of it.
pub const UNDECLARED: u32 = 99;

/// What the test plugin's VST 3 controller maps, and nothing else: `(event input, channel, controller, parameter)`, a
/// controller of 128 the channel pressure and 129 the pitch bend. Input 1 is there under `script::SECOND_NOTE_INPUT`.
pub const VST3_MAPPING: [(u16, u16, u16, u32); 9] = [
    (0, 0, 74, id::GAIN),
    (0, 1, 74, id::TONE),
    (1, 0, 74, id::MODE),
    (0, 0, 129, id::TONE),
    (0, 0, 128, id::MODE),
    (0, 0, 1, id::HIDDEN),
    (0, 0, 2, id::METER),
    (0, 0, 3, UNDECLARED),
    (0, 15, 0, id::GAIN),
];

/// The latency the render mode `Delay` reports, in frames.
pub const LATENCY: u32 = 137;
/// The frames of the release of [`script::RELEASE_TAIL`].
pub const RELEASE_FRAMES: u32 = 1024;
/// The tail the plugin reports unless the script says otherwise, in frames.
pub const DEFAULT_TAIL: usize = 8191;
/// The finite tail of [`script::PAST_CAP_TAIL`], in frames: 61 seconds at 48 kHz.
pub const PAST_CAP_TAIL: usize = 61 * 48_000;

/// The id of the test plugin's port configuration of stereo main ports.
pub const STEREO_CONFIG: u32 = 10;
/// The id of the one of mono main ports.
pub const MONO_CONFIG: u32 = 11;
/// The id of the one of mono main ports and a second, stereo, output.
pub const TWO_OUTPUTS: u32 = 12;

/// The CLAP test plugin's port configurations, in its order.
pub fn port_configs() -> Vec<PortConfig> {
    let config = |id, name: &str, audio_outputs, main| PortConfig {
        id: PortConfigId::new(id),
        name: name.to_owned(),
        audio_inputs: 2,
        audio_outputs,
        main_input: Some(main),
        main_output: Some(main),
    };
    vec![
        config(STEREO_CONFIG, "Stereo", 1, ChannelCount::STEREO),
        config(
            TWO_OUTPUTS,
            "Mono with a second output",
            2,
            ChannelCount::MONO,
        ),
        config(MONO_CONFIG, "Mono", 1, ChannelCount::MONO),
    ]
}

/// The CLAP test plugin's ports once [`TWO_OUTPUTS`] is selected.
pub fn two_output_ports() -> Ports {
    let mut ports = ports(Format::Clap);
    ports.audio_inputs[0].channels = ChannelMap::MONO;
    ports.audio_outputs[0].channels = ChannelMap::MONO;
    ports.audio_outputs.push(audio_port(
        "Second out",
        PortRole::Aux,
        ChannelMap::STEREO,
        true,
    ));
    ports
}

fn audio_port(name: &str, role: PortRole, channels: ChannelMap, default_active: bool) -> AudioPort {
    AudioPort {
        name: name.to_owned(),
        role,
        channels,
        default_active,
    }
}

fn note_port(name: &str) -> Vec<EventPort> {
    vec![EventPort {
        name: name.to_owned(),
        channels: ChannelCount::from(16),
    }]
}

/// The ports the test plugin declares: a main stereo input and output, an aux mono input, and a note port each way of
/// 16 channels. A CLAP port has no default-active flag, so its aux input is active; a VST 3 aux bus is not.
pub fn ports(format: Format) -> Ports {
    let aux_active = match format {
        Format::Clap => true,
        Format::Vst3 => false,
        // "Bus index 0 is enabled by default" (`AUAudioUnitBus.enabled`).
        Format::Au => false,
    };
    let event_inputs = match format {
        Format::Clap | Format::Vst3 => "Notes in",
        // A virtual cable has no name to declare.
        Format::Au => "MIDI 1",
    };
    Ports {
        audio_inputs: vec![
            audio_port("Main in", PortRole::Main, ChannelMap::STEREO, true),
            audio_port("Aux in", PortRole::Aux, ChannelMap::MONO, aux_active),
        ],
        audio_outputs: vec![audio_port(
            "Main out",
            PortRole::Main,
            ChannelMap::STEREO,
            true,
        )],
        event_inputs: note_port(event_inputs),
        event_outputs: note_port("Notes out"),
    }
}

/// The layout an activation with no request has: the ports the plugin has active by default, with the channels it
/// declares. CLAP has the aux input active; a VST 3 aux bus is not.
///
/// # Panics
///
/// Never: it has one entry per audio port of [`ports`].
pub fn default_layout(format: Format) -> Layout {
    let aux = match format {
        Format::Clap => Some(ChannelMap::MONO),
        Format::Vst3 | Format::Au => None,
    };
    Layout::new(
        &ports(format),
        vec![Some(ChannelMap::STEREO), aux],
        vec![Some(ChannelMap::STEREO)],
    )
    .expect("one entry per audio port")
}

/// What the plugin recorded of being told the setup, in the order the calls arrived: CLAP's `activate` (the smallest
/// block, then the largest block and the rate); VST 3's `setupProcessing` (the largest block and the rate), then
/// `setActive(true)`, which carries neither. Each is `(kind, id, value)`.
pub fn setup_records(format: Format, max_block: u32, rate: f64) -> Vec<(Kind, u32, f64)> {
    match format {
        Format::Clap => vec![(Kind::MinBlock, 1, 0.0), (Kind::Activate, max_block, rate)],
        Format::Vst3 => vec![(Kind::Setup, max_block, rate), (Kind::Activate, 0, 0.0)],
        Format::Au => vec![(Kind::Activate, max_block, rate)],
    }
}

/// What the plugin recorded of the host switching the audio ports of the default layout, in the order the calls
/// arrived:
/// `(id, value)` with an output's id 65536 above its index and the value 1 for on. CLAP tells every port; VST 3 tells
/// every bus too.
pub fn default_port_records(format: Format) -> Vec<(u32, f64)> {
    match format {
        Format::Clap => vec![(0, 1.0), (1, 1.0), (65536, 1.0)],
        Format::Vst3 => vec![(0, 1.0), (1, 0.0), (65536, 1.0)],
        // A bus is switched by itself; the aux input is off unless the app asks for it.
        Format::Au => vec![(0, 1.0), (1, 0.0), (65536, 1.0)],
    }
}

/// What the plugin recorded of being asked for mono main ports: `(id, value)` per port asked, the value the channels,
/// an output's id 65536 above its index. CLAP asks only the ports that change; VST 3 sends the arrangement of every
/// audio bus, both directions.
pub fn layout_records(format: Format) -> Vec<(u32, f64)> {
    match format {
        Format::Clap => vec![(0, 1.0), (65536, 1.0)],
        Format::Vst3 => vec![(0, 1.0), (1, 1.0), (65536, 1.0)],
        Format::Au => vec![(0, 1.0), (65536, 1.0)],
    }
}

/// What the CLAP plugin recorded of a stereo configuration being selected: each main port asked for two channels.
pub fn stereo_records() -> Vec<(u32, f64)> {
    vec![(0, 2.0), (65536, 2.0)]
}

/// What the plugin recorded of being asked for mono main ports while its aux input declares no channels: the aux bus is
/// offered its current, empty arrangement.
pub fn empty_aux_records() -> Vec<(u32, f64)> {
    vec![(0, 1.0), (1, 0.0), (65536, 1.0)]
}

/// What the CLAP plugin logs as a warning from `destroy`, when its script says so.
pub const LAST_MESSAGE: &str = "tutti.shared is destroyed";

/// How an activation that asks a main port for three discrete channels fails: CLAP can say it and the plugin declines;
/// no VST 3 arrangement is it, so the plugin is not asked.
pub fn discrete_error(format: Format) -> ErrorKind {
    match format {
        Format::Clap => ErrorKind::Refused,
        Format::Vst3 => ErrorKind::Unsupported,
        Format::Au => ErrorKind::Refused,
    }
}

/// What the plugin recorded of the host ending an activated plugin: processing never started, so the component is
/// deactivated and then ended, and CLAP's one object is all there is; VST 3's controller ends after it. Each list is
/// one object's records, after what the activation recorded before them.
pub fn closing_records(format: Format) -> Vec<Vec<Kind>> {
    match format {
        Format::Clap => vec![vec![
            Kind::Init,
            Kind::RenderMode,
            Kind::PortActive,
            Kind::PortActive,
            Kind::PortActive,
            Kind::MinBlock,
            Kind::Activate,
            Kind::Deactivate,
            Kind::Terminate,
        ]],
        Format::Vst3 => vec![
            vec![
                Kind::Init,
                Kind::Connect,
                Kind::Setup,
                Kind::RenderMode,
                Kind::PortActive,
                Kind::PortActive,
                Kind::PortActive,
                Kind::EventBusActive,
                Kind::EventBusActive,
                Kind::Activate,
                Kind::Deactivate,
                Kind::Terminate,
            ],
            vec![
                Kind::Init,
                Kind::Connect,
                Kind::ComponentState,
                Kind::Terminate,
            ],
        ],
        Format::Au => vec![vec![
            Kind::Init,
            Kind::PortActive,
            Kind::PortActive,
            Kind::PortActive,
            Kind::RenderMode,
            Kind::Activate,
            Kind::Deactivate,
            Kind::Terminate,
        ]],
    }
}

/// The aux input once the script makes its layout odd: three channels no named map holds.
pub fn odd_aux() -> ChannelMap {
    ChannelMap::Discrete(ChannelCount::from(3))
}

/// The kind of error a port the plugin makes unreadable gives: CLAP's port with `CLAP_INVALID_ID` is malformed; VST 3's
/// bus info that the plugin refuses is refused.
pub fn unreadable_port(format: Format) -> ErrorKind {
    match format {
        Format::Clap => ErrorKind::Malformed,
        Format::Vst3 => ErrorKind::Refused,
        Format::Au => unreachable!("Apple's interface has no unreadable bus"),
    }
}

/// What the reason of an unreadable `Mode` says when the plugin declares it unreadable: CLAP's span of 3.5 is no whole
/// number of steps, which the layer finds; VST 3's negative step count is what the binding refuses.
pub fn unreadable_param_cause(format: Format) -> &'static str {
    match format {
        Format::Clap => "not a whole number of steps",
        Format::Vst3 => "negative step count",
        Format::Au => "above the last end",
    }
}

/// What the test plugin declares of one parameter, in the plugin's own unit.
#[derive(Clone, Copy, Debug)]
pub struct Param {
    /// The id, the same in every format.
    pub id: u32,
    /// The name.
    pub name: &'static str,
    /// The group path, outermost first.
    pub group: &'static [&'static str],
    /// The least and the greatest plain value, as the layer reads them from the plugin.
    pub ends: (f64, f64),
    /// The step count, `None` for a continuous parameter.
    pub steps: Option<u32>,
    /// The default, plain.
    pub default: f64,
    /// The flags.
    pub flags: ParamFlags,
}

const AUTO: ParamFlags = ParamFlags::AUTOMATABLE;
const MODULATED: ParamFlags = ParamFlags::MODULATABLE;

/// The parameters of the test plugin in the order it lists them. `Tone` is a decreasing log map in VST 3
/// (`plain = 20000 * 1000^(-n)`), so its ends are asked of the plugin as 20000 then 20 and the range is 20 to 20000.
pub const PARAMS: [Param; 6] = [
    Param {
        id: 0,
        name: "Gain",
        group: &[],
        ends: (-12.0, 0.0),
        steps: None,
        default: -6.0,
        flags: AUTO.union(MODULATED),
    },
    Param {
        id: 1,
        name: "Mode",
        group: &[],
        ends: (0.0, 3.0),
        steps: Some(3),
        default: 0.0,
        flags: AUTO,
    },
    Param {
        id: 2,
        name: "Meter",
        group: &[],
        ends: (0.0, 1.0),
        steps: None,
        default: 0.0,
        flags: ParamFlags::READ_ONLY.union(MODULATED),
    },
    Param {
        id: 3,
        name: "Hidden",
        group: &[],
        ends: (0.0, 1.0),
        steps: None,
        default: 0.0,
        flags: ParamFlags::HIDDEN,
    },
    Param {
        id: 4,
        name: "Script",
        group: &[],
        ends: (0.0, 255.0),
        steps: Some(255),
        default: 0.0,
        flags: AUTO.union(ParamFlags::HIDDEN),
    },
    Param {
        id: 5,
        name: "Tone",
        group: &["Voices", "Filter"],
        ends: (20.0, 20000.0),
        steps: None,
        default: 632.455_532_033_675_9,
        flags: AUTO,
    },
];

/// The `Mode` and `Script` parameters when the plugin's plain conversions of a stepped parameter are the identity
/// (`script::IDENTITY_PLAIN`): the ends are 0 and 1, but the step counts are the declared 3 and 255.
pub const IDENTITY_STEPPED: [Param; 2] = [
    Param {
        ends: (0.0, 1.0),
        ..PARAMS[1]
    },
    Param {
        ends: (0.0, 1.0),
        ..PARAMS[4]
    },
];

/// What a host that switched an input port off flags it with, for a port of one channel: CLAP's `constant_mask` bit
/// per channel (`audio-ports-activation.h`: "filled with 0 and the constant_mask shall be set"), VST 3's
/// `silenceFlags`, a bit per silent channel.
pub fn silent_input_mask(format: Format) -> f64 {
    match format {
        Format::Clap => 1.0,
        Format::Vst3 => 1.0,
        Format::Au => 1.0,
    }
}

/// The channels of every audio port the plugin is handed in each block of the default ports, inputs then outputs:
/// `(id, channels)` with an output's id 65536 above its index. An inactive port is handed to the plugin too.
pub fn block_ports(format: Format) -> Vec<(u32, f64)> {
    match format {
        Format::Clap => vec![(0, 2.0), (1, 1.0), (65536, 2.0)],
        Format::Vst3 => vec![(0, 2.0), (1, 1.0), (65536, 2.0)],
        Format::Au => vec![(0, 2.0), (1, 1.0), (65536, 2.0)],
    }
}

/// What a `reset` does to a processing plugin, before and after the next block: CLAP's `reset`; VST 3 has no reset
/// call, so processing stops and the next block starts it.
pub fn reset_records(format: Format) -> Vec<Kind> {
    match format {
        Format::Clap => vec![Kind::Reset],
        Format::Vst3 => vec![Kind::StopProcessing, Kind::StartProcessing],
        Format::Au => vec![Kind::Reset],
    }
}

/// What a block that writes three changes of one parameter loses when the activation and the output each take one
/// output event and one output parameter change: `(lost by the output, refused by the activation's lists)`. CLAP has
/// one list for events and parameter changes, so the activation's holds two, of which the output keeps one; VST 3 holds
/// one point of a parameter.
pub fn narrow_output(format: Format) -> (u64, u64) {
    match format {
        Format::Clap => (1, 1),
        Format::Vst3 => (0, 2),
        // An Audio Unit writes no parameter changes.
        Format::Au => (0, 0),
    }
}

/// The flags of `param`. VST 3's `kIsHidden` implies `kIsReadOnly` (`ivsteditcontroller.h`); CLAP's hidden parameter
/// can be set. VST 3 has no modulation, so none of its parameters is modulatable.
pub fn flags(format: Format, param: &Param) -> ParamFlags {
    match format {
        Format::Clap => param.flags,
        Format::Vst3 if param.flags.contains(ParamFlags::HIDDEN) => {
            param.flags.difference(MODULATED) | ParamFlags::READ_ONLY
        }
        Format::Vst3 => param.flags.difference(MODULATED),
        // `AudioUnitParameterOptions` hides a parameter from a person, which a host need not be told of; a stepped one
        // is told as an indexed one, and there is no modulation. `Hidden` is one a host cannot automate.
        Format::Au => {
            let mut flags = param.flags.difference(MODULATED | ParamFlags::HIDDEN);
            if param.steps.is_some() {
                flags |= ParamFlags::ENUM;
            }
            flags
        }
    }
}

/// Whether `format` has parameter modulation.
pub fn modulatable(format: Format) -> bool {
    match format {
        Format::Clap => true,
        Format::Vst3 => false,
        Format::Au => false,
    }
}

/// Whether `format` has a note choke.
pub fn chokes(format: Format) -> bool {
    match format {
        Format::Clap => true,
        Format::Vst3 => false,
        Format::Au => false,
    }
}

/// The ids of the test plugin's parameters, by name.
pub mod id {
    /// Hidden, 0..=255, stepped: its value names what the plugin tells its host.
    pub const SCRIPT: u32 = 4;
    /// -12..=0 dB.
    pub const GAIN: u32 = 0;
    /// 0..=3, stepped.
    pub const MODE: u32 = 1;
    /// Read-only.
    pub const METER: u32 = 2;
    /// Hidden, 0..=1.
    pub const HIDDEN: u32 = 3;
    /// The log map from 20000 down to 20.
    pub const TONE: u32 = 5;
}

/// What the plugin is given for the normalized value `n` of `Gain` (-12..=0 dB) and `Mode` (0..=3, stepped): CLAP the
/// plain value, a stepped one at the nearest step with halves away from zero; VST 3 `n` itself, whose steps the plugin
/// decides.
pub fn sent(format: Format, id: u32, n: f64) -> f64 {
    match format {
        Format::Clap => match id {
            id::GAIN => -12.0 + 12.0 * n,
            _ => (3.0 * n).round(),
        },
        Format::Vst3 => n,
        // Apple's interface takes plain values, as `AUValue`, an f32.
        Format::Au => match id {
            id::GAIN => f64::from((-12.0 + 12.0 * n) as f32),
            _ => (3.0 * n).round(),
        },
    }
}

/// The state flags of a transport, from the two headers: CLAP `clap_transport_flags`, VST 3
/// `ProcessContext::StatesAndFlags`.
pub mod transport {
    /// Audio Unit's: `AUHostTransportStateFlags`.
    pub mod au {
        /// `AUHostTransportStateChanged`.
        pub const CHANGED: u32 = 1 << 0;
        /// `AUHostTransportStateMoving`.
        pub const MOVING: u32 = 1 << 1;
        /// `AUHostTransportStateRecording`.
        pub const RECORDING: u32 = 1 << 2;
        /// `AUHostTransportStateCycling`.
        pub const CYCLING: u32 = 1 << 3;
    }

    /// CLAP's.
    pub mod clap {
        /// `CLAP_TRANSPORT_HAS_TEMPO`.
        pub const HAS_TEMPO: u32 = 1 << 0;
        /// `CLAP_TRANSPORT_HAS_BEATS_TIMELINE`.
        pub const HAS_BEATS: u32 = 1 << 1;
        /// `CLAP_TRANSPORT_HAS_SECONDS_TIMELINE`.
        pub const HAS_SECONDS: u32 = 1 << 2;
        /// `CLAP_TRANSPORT_HAS_TIME_SIGNATURE`.
        pub const HAS_SIGNATURE: u32 = 1 << 3;
        /// `CLAP_TRANSPORT_IS_PLAYING`.
        pub const PLAYING: u32 = 1 << 4;
        /// `CLAP_TRANSPORT_IS_RECORDING`.
        pub const RECORDING: u32 = 1 << 5;
        /// `CLAP_TRANSPORT_IS_LOOP_ACTIVE`.
        pub const LOOP: u32 = 1 << 6;
    }

    /// VST 3's.
    pub mod vst3 {
        /// `kPlaying`.
        pub const PLAYING: u32 = 1 << 1;
        /// `kCycleActive`.
        pub const CYCLE_ACTIVE: u32 = 1 << 2;
        /// `kRecording`.
        pub const RECORDING: u32 = 1 << 3;
        /// `kSystemTimeValid`.
        pub const SYSTEM_TIME: u32 = 1 << 8;
        /// `kProjectTimeMusicValid`.
        pub const MUSIC: u32 = 1 << 9;
        /// `kTempoValid`.
        pub const TEMPO: u32 = 1 << 10;
        /// `kBarPositionValid`.
        pub const BAR: u32 = 1 << 11;
        /// `kCycleValid`.
        pub const CYCLE: u32 = 1 << 12;
        /// `kTimeSigValid`.
        pub const SIGNATURE: u32 = 1 << 13;
    }
}

/// What the test plugin registers with a run loop.
pub mod run_loop {
    /// The periods of its timers, in milliseconds: the first, the second and the editor's.
    pub const PERIODS_MS: [u64; 3] = [30, 70, 50];
    /// Its descriptors: numbers that name nothing.
    pub const FIRST_FD: i32 = 901;
    /// The second.
    pub const SECOND_FD: i32 = 902;
    /// The one it registers through the editor's frame, which no other case does.
    pub const FRAME_FD: i32 = 903;
}
