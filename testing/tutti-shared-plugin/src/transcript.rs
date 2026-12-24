//! The state blob the plugin saves, read: its one definition, owned by the plugin that writes it, so the
//! contract parses what a host did with no code of its own for the layout.
//!
//! The blob is little-endian: [`MAGIC`], the script word (`u32`), the six parameter values (`f64`, normalized, in
//! id order), the count of records the plugin had no room for (`u32`), the record count (`u32`), and the records,
//! each a kind byte, an id (`u32`) and a value (`f64`). Then the saving object's serial number (`u32`), the count of
//! ended objects the plugin's library remembers (`u32`) and each of them: its serial number (`u32`), its record count
//! (`u32`) and the kind byte of each record. Then the count of parent windows the library's editors hold (`u32`) and
//! each handle (`u64`). Then the name and the version the host gave the saving object, each its length (`u32`) and its
//! bytes. Then what the state calls said the last save (`u32`) and the last load (`u32`) were for. Restoring it sets
//! the script word and the values and imports nothing else: a restored plugin starts its own transcript.

use std::fmt;

/// The blob's first four bytes.
pub const MAGIC: [u8; 4] = *b"TSP1";
/// The most records one transcript holds; a later one is counted in [`Saved::dropped`].
pub const CAPACITY: usize = 1024;
/// The most ended objects the library remembers, and so a blob names.
pub const FAREWELLS: usize = 64;
/// How many parameter values the blob holds.
pub const VALUES: usize = 6;

const RECORD_SIZE: usize = 13;
const HEAD_SIZE: usize = 4 + 4 + VALUES * 8 + 4 + 4;

/// What the host did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    /// The plugin was initialized (CLAP `init`, VST 3 `IPluginBase::initialize`).
    Init,
    /// Activated: in CLAP the `id` is the largest block and the `value` the sample rate; in VST 3 (`setActive(true)`,
    /// which carries neither) both are 0 and the block and rate are the [`Kind::Setup`] before it.
    Activate,
    /// Deactivated.
    Deactivate,
    /// Processing started.
    StartProcessing,
    /// Processing stopped.
    StopProcessing,
    /// The plugin was reset.
    Reset,
    /// A state was restored: the `id` is its length in bytes.
    Restore,
    /// An audio port was switched: the `id` is the port's index, plus 65536 for an output; the `value` is 1 for
    /// active and 0 for inactive.
    PortActive,
    /// VST 3 `setupProcessing`: the `id` is the largest block, the `value` the sample rate.
    Setup,
    /// VST 3 `IEditController::setComponentState`: the `id` is the stream's length in bytes.
    ComponentState,
    /// VST 3 `IConnectionPoint::connect`.
    Connect,
    /// CLAP `activate`'s smallest block, the `id`, recorded just before the [`Kind::Activate`] it came with.
    MinBlock,
    /// An event bus was switched (VST 3 `activateBus` of an event bus): the `id` is the bus's index, plus 65536 for an
    /// output; the `value` is 1 for active and 0 for inactive.
    EventBusActive,
    /// The plugin object was destroyed (CLAP `destroy`, VST 3 `IPluginBase::terminate` of the object).
    Terminate,
    /// A layout was asked of an audio port (CLAP `apply_configuration`, one record per request; VST 3
    /// `setBusArrangements`, one per bus of the lists, inputs then outputs): the `id` is the port's index, plus 65536 for
    /// an output; the `value` is the channels asked.
    Layout,
    /// A block was processed, or refused: the `id` is its frames and the `value` its steady time, -1 when the host
    /// gave none (CLAP `steady_time`; VST 3 `continousTimeSamples` when `kContTimeValid`).
    Block,
    /// The transport of the block before it (CLAP `clap_process::transport`, VST 3 `ProcessData::processContext`):
    /// the `id` is its flags as received (`flags`, `state`), the `value` 1, or 0 when the pointer was null. A
    /// [`Kind::TransportValue`] follows for each field its flags make valid.
    Transport,
    /// One field of the [`Kind::Transport`] before it: the `id` is one of [`field`], the `value` as received (a CLAP
    /// position is its fixed-point count).
    TransportValue,
    /// The channels of one audio port of a block: the `id` is the port's index, plus 65536 for an output.
    BusChannels,
    /// The silent channels of one input port of a block, as the host flagged them: the `id` is the port's index, the
    /// `value` the mask (CLAP `constant_mask`, VST 3 `silenceFlags`).
    BusSilence,
    /// Whether the block's output lists for events and parameter changes were both given: the `value` is 1 when they
    /// were and 0 when one was null. CLAP has one list, `out_events`.
    OutputLists,
    /// The render mode the host set: the `value` is 1 for offline and 0 for realtime (CLAP `clap.render`; VST 3
    /// `ProcessSetup::processMode`).
    RenderMode,
    /// A parameter value given to the processor (CLAP `CLAP_EVENT_PARAM_VALUE`, in `process` or `flush`; a VST 3 point
    /// of the input changes): the `id` is the parameter's, the `value` as received (plain in CLAP, normalized in VST 3).
    ParamIn,
    /// The sample offset of the [`Kind::ParamIn`] before it: the `id` is the parameter's, the `value` the offset.
    ParamAt,
    /// CLAP only: the cookie of the [`Kind::ParamIn`] before it: the `value` is 1 when it is the one `get_info` gave
    /// for the parameter and 0 when it is not.
    ParamCookie,
    /// VST 3 `IEditController::setParamNormalized`: the `id` is the parameter's, the `value` as received.
    ControllerSet,
    /// VST 3 `IEditControllerHostEditing::beginEditFromHost` of the parameter `id`.
    BeginEdit,
    /// VST 3 `IEditControllerHostEditing::endEditFromHost` of the parameter `id`.
    EndEdit,
    /// A note on given to the processor (CLAP `CLAP_EVENT_NOTE_ON`, VST 3 `kNoteOnEvent`): the `id` is
    /// [`note_address`], the `value` the note id, -1 for none. [`Kind::NoteAt`] and [`Kind::NoteVelocity`] follow.
    NoteOn,
    /// A note off, as [`Kind::NoteOn`].
    NoteOff,
    /// The sample offset of the note before it: the `id` is its [`note_address`], the `value` the offset.
    NoteAt,
    /// The velocity of the note before it: the `id` is its [`note_address`].
    NoteVelocity,
    /// A MIDI message given to the processor (CLAP `CLAP_EVENT_MIDI`): the `id` is the port, the `value` the three
    /// bytes as `status << 16 | data1 << 8 | data2`. [`Kind::EventAt`] follows.
    Midi,
    /// A System Exclusive message given to the processor (CLAP `CLAP_EVENT_MIDI_SYSEX`, VST 3 `kDataEvent` of
    /// `kMidiSysEx`): the `id` is the port, the `value` the length. [`Kind::SysExBytes`] follow, for its first
    /// [`SYSEX_RECORDED`] bytes, and then [`Kind::EventAt`].
    SysEx,
    /// Up to four bytes of the message before it: the `id` is the bytes, the first lowest, the `value` how many.
    SysExBytes,
    /// A note expression given to the processor (CLAP `CLAP_EVENT_NOTE_EXPRESSION`, VST 3
    /// `kNoteExpressionValueEvent`): the `id` is the format's expression id, the `value` as received.
    /// [`Kind::EventFor`] and [`Kind::EventAt`] follow.
    Expression,
    /// VST 3 `kPolyPressureEvent`: the `id` is the [`note_address`], the `value` the pressure.
    /// [`Kind::EventFor`] and [`Kind::EventAt`] follow.
    Pressure,
    /// What the event before it is for: the `id` is the [`note_address`] it names (CLAP; VST 3's note expression
    /// names a port alone, so channel and key are 0 there), the `value` the note id, -1 for none.
    EventFor,
    /// The sample offset of the event before it: the `value` is the offset.
    EventAt,
    /// CLAP `on_main_thread`.
    MainThread,
    /// CLAP `clap_plugin_params::flush`: the `id` is how many events the input list holds, the `value` 1 when an output
    /// list was given. What each event was follows, as in a block. A VST 3 flush is a [`Kind::Block`] of no frames.
    Flush,
    /// The editor was made (CLAP `gui.create`, the `id` the window api and the `value` 1 when floating; VST 3
    /// `createView`).
    EditorCreate,
    /// VST 3 `IPlugView::setFrame`: the `value` is 1 for a frame and 0 for null.
    EditorFrame,
    /// The scale (CLAP `gui.set_scale`, VST 3 `setContentScaleFactor`): the `value` is the factor as received.
    EditorScale,
    /// The window (CLAP `gui.set_parent`, VST 3 `attached`): the `id` is the window system (1 Win32, 2 Cocoa, 3 X11),
    /// the `value` the handle.
    EditorParent,
    /// CLAP `gui.show`.
    EditorShow,
    /// The size was asked (CLAP `gui.get_size`, VST 3 `getSize`).
    EditorSize,
    /// Whether it resizes was asked (CLAP `gui.can_resize`, VST 3 `canResize`).
    EditorCanResize,
    /// A size to adjust (CLAP `gui.adjust_size`, VST 3 `checkSizeConstraint`): the `id` is the width and the `value`
    /// the height.
    EditorAdjust,
    /// A size set (CLAP `gui.set_size`, VST 3 `onSize`), as [`Kind::EditorAdjust`].
    EditorSetSize,
    /// VST 3 `IPlugView::removed`.
    EditorRemoved,
    /// The editor ended (CLAP `gui.destroy`; VST 3 the view's last reference released).
    EditorDestroy,
    /// What the host answered a request of the plugin's: the `id` is 0 for a resize, 1 for a show and 2 for a hide, the
    /// `value` 1 for yes.
    EditorAnswer,
    /// A timer's callback (CLAP `on_timer`, VST 3 `onTimer`): the `id` is the timer's slot, or `u32::MAX` for a CLAP
    /// id the plugin has no timer of.
    TimerCalled,
    /// A descriptor's callback (CLAP `on_fd`, VST 3 `onFDIsSet`): the `id` is the descriptor, the `value` CLAP's flags
    /// as received, or the VST 3 handler's slot.
    FdCalled,
    /// CLAP only: a parameter modulation given to the processor (`CLAP_EVENT_PARAM_MOD`): the `id` is the
    /// parameter's, the `value` the plain amount as received. [`Kind::ModulationAt`] and [`Kind::ParamCookie`]
    /// follow. The plugin only records it.
    Modulation,
    /// The sample offset of the [`Kind::Modulation`] before it: the `id` is the parameter's, the `value` the offset.
    ModulationAt,
    /// CLAP only: a note choke (`CLAP_EVENT_NOTE_CHOKE`): the `id` is [`note_address`], the `value` the note id, -1
    /// for none. [`Kind::NoteAt`] follows.
    NoteChoke,
    /// VST 3 `IPlugView::onFocus`: the `id` is 1 for focus gained, 0 for lost.
    EditorFocus,
    /// VST 3 `IPlugView::onKeyDown` and `onKeyUp`: the `id` is the character, the `value` 1 for down and 0 for up.
    EditorKey,
    /// The track the host gave: CLAP `clap.track-info` `changed`, after which the plugin reads the host's
    /// `track_info.get` (which it also does at `activate`), and VST 3 `IInfoListener::setChannelContextInfos`. The
    /// `value` is 1 when the host gave a track; in CLAP 0 when its `get` answered `changed` false and -1 when it has
    /// no such extension. The `id` is the flags of the track as CLAP's `HAS_*` bits, 0 when none was given.
    /// [`Kind::TrackName`] and [`Kind::TrackColor`] follow a track.
    Track,
    /// The name of the track before it: the `id` is its first four bytes, the first lowest, the `value` its length.
    TrackName,
    /// The colour of the track before it: the `id` is `0xAARRGGBB`, the `value` the track's audio channel count.
    TrackColor,
    /// The host answered the plugin's `popup` of a context menu: the `id` is the parameter the menu is for, `u32::MAX`
    /// for the whole plugin, and the `value` 1 when it accepted.
    MenuPopup,
    /// CLAP's `context_menu.populate`, with the `id` of [`Kind::MenuPopup`].
    MenuPopulate,
    /// An entry of a context menu ran: the `id` is its action or tag, the `value` the parameter its menu was for.
    MenuRun,
    /// Audio Units only: a MIDI 2.0 channel voice message other than a note on or off, as it arrived: the `id` is the
    /// first word of its packet, which names the group and the channel, the `value` the second. [`Kind::EventFor`]
    /// (the `id` the cable) and [`Kind::EventAt`] follow.
    Ump,
    /// What the host does with automation. CLAP `param_indication.set_automation`: the `id` is the parameter, the
    /// `value` the state as received, and [`Kind::IndicationColor`] follows. VST 3 `setAutomationState`: the `id` is
    /// `u32::MAX`, the `value` the state as received.
    Automation,
    /// CLAP `param_indication.set_mapping`: the `id` is the parameter, the `value` 1 when it has a mapping. Two
    /// [`Kind::IndicationText`], the label and the description, and [`Kind::IndicationColor`] follow.
    Mapping,
    /// A text of the [`Kind::Mapping`] before it: the `id` is its first four bytes, the first lowest, the `value` its
    /// length, or -1 for none.
    IndicationText,
    /// The colour of the [`Kind::Automation`] or [`Kind::Mapping`] before it: the `id` is `0xAARRGGBB`, the `value` 1,
    /// or 0 for none.
    IndicationColor,
}

/// What a [`Kind::TransportValue`] is of. The host's system time is not recorded: it is a clock's.
pub mod field {
    /// CLAP `tempo`, VST 3 `tempo`.
    pub const TEMPO: u32 = 0;
    /// CLAP `tempo_inc`.
    pub const TEMPO_INCREMENT: u32 = 1;
    /// CLAP `tsig_num`, VST 3 `timeSigNumerator`.
    pub const SIGNATURE_NUMERATOR: u32 = 2;
    /// CLAP `tsig_denom`, VST 3 `timeSigDenominator`.
    pub const SIGNATURE_DENOMINATOR: u32 = 3;
    /// CLAP `song_pos_beats`, VST 3 `projectTimeMusic`.
    pub const BEATS: u32 = 4;
    /// CLAP `bar_start`, VST 3 `barPositionMusic`.
    pub const BAR_START: u32 = 5;
    /// CLAP `bar_number`.
    pub const BAR_NUMBER: u32 = 6;
    /// CLAP `loop_start_beats`, VST 3 `cycleStartMusic`.
    pub const LOOP_START_BEATS: u32 = 7;
    /// CLAP `loop_end_beats`, VST 3 `cycleEndMusic`.
    pub const LOOP_END_BEATS: u32 = 8;
    /// CLAP `song_pos_seconds`.
    pub const SECONDS: u32 = 9;
    /// CLAP `loop_start_seconds`.
    pub const LOOP_START_SECONDS: u32 = 10;
    /// CLAP `loop_end_seconds`.
    pub const LOOP_END_SECONDS: u32 = 11;
    /// VST 3 `sampleRate`.
    pub const SAMPLE_RATE: u32 = 12;
    /// VST 3 `projectTimeSamples`.
    pub const PROJECT_SAMPLES: u32 = 13;
    /// VST 3 `continousTimeSamples`.
    pub const CONTINUOUS_SAMPLES: u32 = 14;
    /// Audio Units' `sampleOffsetToNextBeat`.
    pub const SAMPLES_TO_NEXT_BEAT: u32 = 15;
}

/// The most bytes of one System Exclusive message the transcript records.
pub const SYSEX_RECORDED: usize = 64;

/// A note record's `id`: the port, the channel and the key.
#[must_use]
pub fn note_address(port: u16, channel: u16, key: u16) -> u32 {
    u32::from(port) << 24 | u32::from(channel) << 8 | u32::from(key)
}

const KINDS: [Kind; 71] = [
    Kind::Init,
    Kind::Activate,
    Kind::Deactivate,
    Kind::StartProcessing,
    Kind::StopProcessing,
    Kind::Reset,
    Kind::Restore,
    Kind::PortActive,
    Kind::Setup,
    Kind::ComponentState,
    Kind::Connect,
    Kind::MinBlock,
    Kind::EventBusActive,
    Kind::Terminate,
    Kind::Layout,
    Kind::Block,
    Kind::BusChannels,
    Kind::BusSilence,
    Kind::OutputLists,
    Kind::RenderMode,
    Kind::ParamIn,
    Kind::ParamAt,
    Kind::ParamCookie,
    Kind::ControllerSet,
    Kind::BeginEdit,
    Kind::EndEdit,
    Kind::NoteOn,
    Kind::NoteOff,
    Kind::NoteAt,
    Kind::NoteVelocity,
    Kind::Midi,
    Kind::SysEx,
    Kind::SysExBytes,
    Kind::Expression,
    Kind::Pressure,
    Kind::EventFor,
    Kind::EventAt,
    Kind::MainThread,
    Kind::Transport,
    Kind::TransportValue,
    Kind::Flush,
    Kind::EditorCreate,
    Kind::EditorFrame,
    Kind::EditorScale,
    Kind::EditorParent,
    Kind::EditorShow,
    Kind::EditorSize,
    Kind::EditorCanResize,
    Kind::EditorAdjust,
    Kind::EditorSetSize,
    Kind::EditorRemoved,
    Kind::EditorDestroy,
    Kind::EditorAnswer,
    Kind::TimerCalled,
    Kind::FdCalled,
    Kind::Modulation,
    Kind::ModulationAt,
    Kind::NoteChoke,
    Kind::EditorFocus,
    Kind::EditorKey,
    Kind::Track,
    Kind::TrackName,
    Kind::TrackColor,
    Kind::MenuPopup,
    Kind::MenuPopulate,
    Kind::MenuRun,
    Kind::Ump,
    Kind::Automation,
    Kind::Mapping,
    Kind::IndicationText,
    Kind::IndicationColor,
];

impl Kind {
    pub(crate) fn code(self) -> u8 {
        KINDS.iter().position(|k| *k == self).map_or(0, |i| i as u8)
    }

    /// The kind a code names, or `None` for a code no kind has.
    #[must_use]
    pub fn from_code(code: u32) -> Option<Kind> {
        KINDS.get(usize::try_from(code).ok()?).copied()
    }
}

/// One thing the host did, as the plugin received it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Record {
    /// What it was.
    pub kind: Kind,
    /// Its integer argument, per [`Kind`].
    pub id: u32,
    /// Its real argument, per [`Kind`].
    pub value: f64,
}

/// What an object that ended recorded, as the library remembers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Farewell {
    /// The ended object's [`Saved::serial`].
    pub serial: u32,
    /// The kinds of its records in order; the last is [`Kind::Terminate`].
    pub kinds: Vec<Kind>,
}

/// A saved state, parsed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saved {
    /// The script word.
    pub word: u32,
    /// The parameter values, normalized, in id order.
    pub values: [f64; VALUES],
    /// How many records did not fit in [`CAPACITY`].
    pub dropped: u32,
    /// The records of the object that saved, in the order the host's calls arrived.
    pub records: Vec<Record>,
    /// The number that names the object that saved: each object of the library has its own.
    pub serial: u32,
    /// The objects that ended while the library has been loaded, in the order they ended. How long that is depends on
    /// the OS (some never unload a library), so it may name objects of a much earlier use of the library: look one up
    /// by its serial number.
    pub farewells: Vec<Farewell>,
    /// The handles of the parent windows the library's editors hold, one per editor attached and not yet ended.
    pub parents: Vec<u64>,
    /// The name the host gave the object that saved (CLAP `clap_host.name`; VST 3 `IHostApplication::getName`, which
    /// the component asks).
    pub host_name: String,
    /// The version the host gave (CLAP `clap_host.version`); empty in VST 3, which has none.
    pub host_version: String,
    /// What the host said the save that wrote this blob was for: [`Saved::PROJECT`], [`Saved::PRESET`], or `0` when
    /// it said nothing (CLAP `clap.state-context`; VST 3 the stream's `StateType`).
    pub saved_for: u32,
    /// What the host said the last state the object loaded was for, likewise.
    pub loaded_for: u32,
}

impl Saved {
    /// A state of a project.
    pub const PROJECT: u32 = 1;
    /// A state of a preset.
    pub const PRESET: u32 = 2;

    /// The records of one kind, in order.
    pub fn of(&self, kind: Kind) -> impl Iterator<Item = &Record> {
        self.records.iter().filter(move |r| r.kind == kind)
    }

    /// What the ended object `serial` recorded, or `None` when the library does not remember one.
    #[must_use]
    pub fn farewell(&self, serial: u32) -> Option<&[Kind]> {
        self.farewells
            .iter()
            .find(|f| f.serial == serial)
            .map(|f| f.kinds.as_slice())
    }
}

/// Why a blob is not a state of this plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseError {
    /// The first four bytes are not [`MAGIC`].
    BadMagic,
    /// The blob ends before its counts say.
    Truncated,
    /// Bytes follow the last record.
    TrailingBytes,
    /// A record names a kind this version does not know.
    UnknownKind(u8),
    /// More records than [`CAPACITY`], in one list.
    TooManyRecords(u32),
    /// More ended objects than [`FAREWELLS`].
    TooManyFarewells(u32),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::BadMagic => f.write_str("not a tutti-shared-plugin state: bad magic"),
            ParseError::Truncated => f.write_str("the state ends before its counts say"),
            ParseError::TrailingBytes => f.write_str("bytes follow the last record"),
            ParseError::UnknownKind(k) => write!(f, "unknown record kind {k}"),
            ParseError::TooManyRecords(n) => {
                write!(f, "{n} records, more than the {CAPACITY} the plugin holds")
            }
            ParseError::TooManyFarewells(n) => {
                write!(
                    f,
                    "{n} ended objects, more than the {FAREWELLS} the library remembers"
                )
            }
        }
    }
}

impl std::error::Error for ParseError {}

/// Parses a saved state.
///
/// # Errors
///
/// A [`ParseError`] names what makes the blob not a state of this plugin.
#[allow(
    clippy::missing_panics_doc,
    reason = "every slice is bounds-checked against the head size above"
)]
pub fn parse(bytes: &[u8]) -> Result<Saved, ParseError> {
    if bytes.len() < 4 {
        return Err(ParseError::Truncated);
    }
    if bytes[..4] != MAGIC {
        return Err(ParseError::BadMagic);
    }
    if bytes.len() < HEAD_SIZE {
        return Err(ParseError::Truncated);
    }
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
    let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"));
    let mut values = [0.0; VALUES];
    for (i, v) in values.iter_mut().enumerate() {
        *v = f64_at(8 + i * 8);
    }
    let dropped = u32_at(HEAD_SIZE - 8);
    let count = u32_at(HEAD_SIZE - 4);
    if count as usize > CAPACITY {
        return Err(ParseError::TooManyRecords(count));
    }
    let mut body = Cursor(&bytes[HEAD_SIZE..]);
    let mut records = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let kind = body.kind()?;
        records.push(Record {
            kind,
            id: body.u32()?,
            value: f64::from_le_bytes(body.take()?),
        });
    }
    let serial = body.u32()?;
    let ended = body.u32()?;
    if ended as usize > FAREWELLS {
        return Err(ParseError::TooManyFarewells(ended));
    }
    let mut farewells = Vec::with_capacity(ended as usize);
    for _ in 0..ended {
        let serial = body.u32()?;
        let count = body.u32()?;
        if count as usize > CAPACITY {
            return Err(ParseError::TooManyRecords(count));
        }
        let kinds = (0..count)
            .map(|_| body.kind())
            .collect::<Result<Vec<_>, _>>()?;
        farewells.push(Farewell { serial, kinds });
    }
    let parents = body.u32()?;
    if parents as usize > CAPACITY {
        return Err(ParseError::TooManyRecords(parents));
    }
    let parents = (0..parents)
        .map(|_| body.take().map(u64::from_le_bytes))
        .collect::<Result<Vec<_>, _>>()?;
    let host_name = body.text()?;
    let host_version = body.text()?;
    let saved_for = body.u32()?;
    let loaded_for = body.u32()?;
    if !body.0.is_empty() {
        return Err(ParseError::TrailingBytes);
    }
    Ok(Saved {
        word: u32_at(4),
        values,
        dropped,
        records,
        serial,
        farewells,
        parents,
        host_name,
        host_version,
        saved_for,
        loaded_for,
    })
}

/// What is left of a blob to read.
struct Cursor<'a>(&'a [u8]);

impl Cursor<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], ParseError> {
        let (head, rest) = self.0.split_first_chunk().ok_or(ParseError::Truncated)?;
        self.0 = rest;
        Ok(*head)
    }

    fn text(&mut self) -> Result<String, ParseError> {
        let length = self.u32()? as usize;
        let (head, rest) = self
            .0
            .split_at_checked(length)
            .ok_or(ParseError::Truncated)?;
        self.0 = rest;
        Ok(String::from_utf8_lossy(head).into_owned())
    }

    fn u32(&mut self) -> Result<u32, ParseError> {
        self.take().map(u32::from_le_bytes)
    }

    fn kind(&mut self) -> Result<Kind, ParseError> {
        let [code] = self.take()?;
        KINDS
            .get(usize::from(code))
            .copied()
            .ok_or(ParseError::UnknownKind(code))
    }
}

/// Writes a state: the inverse of [`parse`], for the plugin and for a test that builds a blob to restore.
///
/// # Panics
///
/// When `saved` holds more than [`CAPACITY`] records in a list, or more than [`FAREWELLS`] ended objects.
#[must_use]
pub fn encode(saved: &Saved) -> Vec<u8> {
    let count = |n: usize, most: usize| {
        assert!(n <= most, "{n} is more than the {most} a blob holds");
        u32::try_from(n)
            .expect("at most a few thousand")
            .to_le_bytes()
    };
    let mut out = Vec::with_capacity(HEAD_SIZE + saved.records.len() * RECORD_SIZE);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&saved.word.to_le_bytes());
    for v in saved.values {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&saved.dropped.to_le_bytes());
    out.extend_from_slice(&count(saved.records.len(), CAPACITY));
    for r in &saved.records {
        out.push(r.kind.code());
        out.extend_from_slice(&r.id.to_le_bytes());
        out.extend_from_slice(&r.value.to_le_bytes());
    }
    out.extend_from_slice(&saved.serial.to_le_bytes());
    out.extend_from_slice(&count(saved.farewells.len(), FAREWELLS));
    for farewell in &saved.farewells {
        out.extend_from_slice(&farewell.serial.to_le_bytes());
        out.extend_from_slice(&count(farewell.kinds.len(), CAPACITY));
        out.extend(farewell.kinds.iter().map(|kind| kind.code()));
    }
    out.extend_from_slice(&count(saved.parents.len(), CAPACITY));
    for parent in &saved.parents {
        out.extend_from_slice(&parent.to_le_bytes());
    }
    for text in [&saved.host_name, &saved.host_version] {
        out.extend_from_slice(&count(text.len(), CAPACITY));
        out.extend_from_slice(text.as_bytes());
    }
    out.extend_from_slice(&saved.saved_for.to_le_bytes());
    out.extend_from_slice(&saved.loaded_for.to_le_bytes());
    out
}
