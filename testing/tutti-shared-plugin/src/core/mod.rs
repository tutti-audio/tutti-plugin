//! The plugin without a format: parameters, script, state and the transcript of what the host did. A format shell
//! decodes its host's calls into the calls below and encodes the answers back; nothing here names a format.

pub(crate) mod editor;
pub(crate) mod gate;
pub(crate) mod menu;
pub(crate) mod modal;
pub(crate) mod names;
pub(crate) mod pages;
pub(crate) mod run_loop;
pub(crate) mod script;
pub(crate) mod spec;
mod transcript_rec;
pub(crate) mod trigger;
mod x_error;

use std::hint::black_box;
use std::ops::{Add, Mul};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use self::script::{Mode, Script, Tail};
use self::transcript_rec::Recorder;
use crate::transcript::{self, Farewell, Kind, SYSEX_RECORDED, Saved, note_address};

/// The channels of the main port, at most.
const CHANNELS: usize = 2;

/// A sample as the block's width has it.
pub(crate) trait Sample:
    Copy + Default + Add<Output = Self> + Mul<Output = Self> + Into<f64>
{
    fn from_u8(value: u8) -> Self;
    /// A sample from the delay line, which holds `f64`: exact for a value that came from this width.
    fn from_f64(value: f64) -> Self;
    /// One half, read from behind a black box so a product with it is computed when the block runs.
    fn half() -> Self;
}

impl Sample for f32 {
    fn from_u8(value: u8) -> Self {
        f32::from(value)
    }

    fn from_f64(value: f64) -> Self {
        value as f32
    }

    fn half() -> Self {
        black_box(0.5)
    }
}

impl Sample for f64 {
    fn from_u8(value: u8) -> Self {
        f64::from(value)
    }

    fn from_f64(value: f64) -> Self {
        value
    }

    fn half() -> Self {
        black_box(0.5)
    }
}

/// The serial number the next object gets.
static NEXT_SERIAL: AtomicU32 = AtomicU32::new(1);

/// What the objects that ended recorded, oldest first. It lives as long as the library stays loaded (on some OSes, as
/// long as the process), so an object still alive can say how another ended, which no object can say of itself.
static ENDED: Mutex<Vec<Farewell>> = Mutex::new(Vec::new());

/// The state of one instance. Every call takes `&self`: the plugin's threads (main and audio) share it.
#[derive(Debug)]
pub(crate) struct Core {
    serial: u32,
    inner: Mutex<Inner>,
}

#[derive(Debug)]
struct Inner {
    script: Script,
    /// The channels of the main input and the main output, which a host may change to mono.
    main_channels: [u32; 2],
    /// Whether it has a second output, which a selected port configuration may give it.
    second_output: bool,
    /// Normalized values in id order.
    values: [f64; spec::COUNT],
    recorder: Recorder,
    /// What the last loaded state was said to be for, as [`Saved::loaded_for`].
    loaded_for: u32,
    /// The delay line of each main channel, and where it is written next.
    delay: [([f64; Mode::LATENCY as usize], usize); CHANNELS],
    /// The `Gain` of the block being processed, for [`Mode::Level`].
    level: GainInBlock,
    /// The notes of the block being processed, for [`Mode::Notes`].
    keys: Keys,
    /// Whether the processor was given the `Script` parameter since the shell last asked.
    triggered: bool,
    /// What `Gain` reads once, under [`trigger::STALE_GAIN`].
    stale_gain: Option<f64>,
    /// An edit waits for the flush the plugin asked for.
    edit_asked: bool,
    /// The size of the object's fake editor.
    editor: (u32, u32),
    /// The handle of the window the editor holds.
    window: Option<u64>,
    /// The ids a CLAP host gave the timers of each slot.
    timers: [Option<u32>; 2],
    live: run_loop::Live,
    /// The name and version the host gave.
    host: (String, String),
}

/// The keys down through one block: those down at its start, one bit a key, and each change.
#[derive(Clone, Copy, Debug, Default)]
struct Keys {
    start: u128,
    now: u128,
    changes: [(u32, u8, bool); NOTES],
    len: usize,
    /// The release that runs at the block's start, and the one that runs at its end.
    release: Option<Release>,
    left: Option<Release>,
}

/// A key that went up, and the frames since.
#[derive(Clone, Copy, Debug)]
struct Release {
    key: u32,
    frames: u32,
}

/// The note changes of one block that [`Mode::Notes`] follows.
const NOTES: usize = 16;

impl Keys {
    fn change(&mut self, key: u16, offset: u32, on: bool) {
        if let Ok(key @ 0..128) = u8::try_from(key) {
            if on {
                self.now |= 1 << key;
            } else {
                self.now &= !(1 << key);
            }
            if self.len < NOTES {
                self.changes[self.len] = (offset, key, on);
                self.len += 1;
            }
        }
    }
}

/// One note on or off as a host gave it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NoteIn {
    pub(crate) on: bool,
    pub(crate) port: u16,
    pub(crate) channel: u16,
    pub(crate) key: u16,
    pub(crate) id: i32,
    pub(crate) velocity: f64,
    pub(crate) offset: u32,
}

/// The `Gain` through one block: what it was at the block's start and what each change made it.
#[derive(Clone, Copy, Debug)]
struct GainInBlock {
    start: f64,
    changes: [(u32, f64); CHANGES],
    len: usize,
}

/// The `Gain` changes of one block that [`Mode::Level`] follows.
const CHANGES: usize = 8;

/// The first four bytes of `text`, the first lowest.
fn head(text: &[u8]) -> u32 {
    let mut head = [0; 4];
    for (slot, byte) in head.iter_mut().zip(text) {
        *slot = *byte;
    }
    u32::from_le_bytes(head)
}

impl Core {
    pub(crate) fn new() -> Core {
        Core {
            serial: NEXT_SERIAL.fetch_add(1, Ordering::Relaxed),
            inner: Mutex::new(Inner {
                script: Script::default(),
                main_channels: [2; 2],
                second_output: false,
                values: spec::PARAMS.map(|p| p.default_normalized()),
                recorder: Recorder::new(),
                loaded_for: 0,
                delay: [([0.0; Mode::LATENCY as usize], 0); CHANNELS],
                level: GainInBlock {
                    start: 0.0,
                    changes: [(0, 0.0); CHANGES],
                    len: 0,
                },
                keys: Keys::default(),
                triggered: false,
                stale_gain: None,
                edit_asked: false,
                editor: editor::SIZE,
                window: None,
                timers: [None; 2],
                live: run_loop::Live::default(),
                host: (String::new(), String::new()),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes one thing the host did.
    pub(crate) fn note(&self, kind: Kind, id: u32, value: f64) {
        self.lock().recorder.note(kind, id, value);
    }

    /// Records who the host said it is.
    pub(crate) fn set_host(&self, name: String, version: String) {
        self.lock().host = (name, version);
    }

    pub(crate) fn script(&self) -> Script {
        self.lock().script
    }

    pub(crate) fn editor_size(&self) -> (u32, u32) {
        self.lock().editor
    }

    /// An editor that grows with the scale ([`trigger::EDITOR_GROWS`]) has its size at `scale`, and tells no one.
    pub(crate) fn scaled(&self, scale: f64) {
        if self.trigger() == trigger::EDITOR_GROWS {
            let (width, height) = editor::SIZE;
            let side = |side: u32| (f64::from(side) * scale).round() as u32;
            self.set_editor_size((side(width), side(height)));
        }
    }

    pub(crate) fn set_editor_size(&self, size: (u32, u32)) {
        self.lock().editor = size;
    }

    /// The host's id of the timer in `slot`.
    pub(crate) fn timer(&self, slot: usize) -> Option<u32> {
        self.lock().timers[slot]
    }

    pub(crate) fn set_timer(&self, slot: usize, id: Option<u32>) {
        self.lock().timers[slot] = id;
    }

    /// The slot of the timer the host names `id`.
    pub(crate) fn timer_slot(&self, id: u32) -> Option<usize> {
        self.lock().timers.iter().position(|t| *t == Some(id))
    }

    /// The editor was given the window `handle`.
    pub(crate) fn take_window(&self, handle: u64) {
        self.lock().window = Some(handle);
        editor::take_parent(handle);
        if self.trigger() == trigger::EDITOR_X_ERROR {
            x_error::make();
        }
    }

    /// Whether the editor holds a window.
    pub(crate) fn has_window(&self) -> bool {
        self.lock().window.is_some()
    }

    /// The editor no longer holds its window.
    pub(crate) fn leave_window(&self) {
        modal::assert_not_running();
        if let Some(handle) = self.lock().window.take() {
            editor::leave_parent(handle);
        }
    }

    /// What the `Script` parameter's value names, one of [`trigger`].
    pub(crate) fn trigger(&self) -> u8 {
        (self.lock().values[index(spec::SCRIPT)] * 255.0).round() as u8
    }

    /// The latency the plugin reports: its script's, and with [`trigger::LATENCY_KNOB`] what `Tone` adds away from
    /// its default.
    pub(crate) fn latency(&self) -> u32 {
        let tone = &spec::PARAMS[index(spec::TONE)];
        // Within a hertz: a host may give the default back through a normalized value.
        let is_turned = self.trigger() == trigger::LATENCY_KNOB
            && (tone.plain(self.lock().values[index(spec::TONE)]) - tone.default).abs() > 1.0;
        let added = if is_turned { trigger::LATENCY_STEP } else { 0 };
        self.script().latency() + added
    }

    /// The trigger the processor was given since the last call.
    pub(crate) fn arrived(&self) -> Option<u8> {
        let triggered = std::mem::take(&mut self.lock().triggered);
        triggered.then(|| self.trigger())
    }

    /// Has the next flush of no events hand over an edit, as [`take_asked_edit`](Self::take_asked_edit)
    /// says.
    pub(crate) fn ask_edit(&self) {
        self.lock().edit_asked = true;
    }

    /// Whether an edit waits for a flush, which is then this one.
    pub(crate) fn take_asked_edit(&self) -> bool {
        std::mem::take(&mut self.lock().edit_asked)
    }

    /// The plain value of a parameter, or `None` for an id the plugin does not declare.
    #[cfg(test)]
    pub(crate) fn plain(&self, id: u32) -> Option<f64> {
        let p = spec::find(id)?;
        Some(p.plain(self.lock().values[index(id)]))
    }

    /// The normalized value of a parameter, or `None` for an id the plugin does not declare.
    pub(crate) fn normalized(&self, id: u32) -> Option<f64> {
        spec::find(id)?;
        Some(self.lock().values[index(id)])
    }

    /// What the plugin answers a host that asks for a plain value: the value, or what the script makes of `Gain`'s.
    pub(crate) fn reported_plain(&self, id: u32) -> Option<f64> {
        let p = spec::find(id)?;
        self.reported_normalized(id).map(|n| p.plain(n))
    }

    /// [`Core::reported_plain`], normalized.
    pub(crate) fn reported_normalized(&self, id: u32) -> Option<f64> {
        let stale = (id == spec::GAIN)
            .then(|| self.lock().stale_gain.take())
            .flatten();
        let value = match stale {
            Some(value) => value,
            None => self.normalized(id)?,
        };
        let script = self.script();
        Some(match id {
            spec::GAIN if script.nan_value => f64::NAN,
            spec::GAIN if script.high_value => 1.5,
            spec::MODE if self.trigger() == trigger::PROGRAM_UNREADABLE => f64::NAN,
            _ => value,
        })
    }

    /// A block starts: what [`Mode::Level`] renders until the block's first change.
    pub(crate) fn begin_block(&self) {
        let mut inner = self.lock();
        let gain = spec::find(spec::GAIN).expect("the spec lists Gain");
        inner.level.start = gain.plain(inner.values[index(spec::GAIN)]);
        inner.level.len = 0;
        inner.keys.start = inner.keys.now;
        inner.keys.len = 0;
        inner.keys.release = inner.keys.left;
    }

    /// The host gave a text to show on a parameter, or none.
    pub(crate) fn indication_text(&self, text: Option<&[u8]>) {
        let bytes = text.unwrap_or_default();
        self.note(
            Kind::IndicationText,
            head(bytes),
            text.map_or(-1.0, |text| text.len() as f64),
        );
    }

    /// The host gave the track the plugin is on: `flags` says what it names, as CLAP's `HAS_*` bits.
    pub(crate) fn track(&self, flags: u32, name: &[u8], color: u32, channels: f64) {
        self.note(Kind::Track, flags, 1.0);
        self.note(Kind::TrackName, head(name), name.len() as f64);
        self.note(Kind::TrackColor, color, channels);
    }

    /// The processor is given a note on or off.
    pub(crate) fn play(&self, note: NoteIn) {
        let mut inner = self.lock();
        let address = note_address(note.port, note.channel, note.key);
        let kind = if note.on { Kind::NoteOn } else { Kind::NoteOff };
        inner.recorder.note(kind, address, f64::from(note.id));
        inner
            .recorder
            .note(Kind::NoteAt, address, f64::from(note.offset));
        inner
            .recorder
            .note(Kind::NoteVelocity, address, note.velocity);
        inner.keys.change(note.key, note.offset, note.on);
    }

    /// The processor is given a note choke, which silences the key.
    pub(crate) fn choke(&self, note: NoteIn) {
        let mut inner = self.lock();
        let address = note_address(note.port, note.channel, note.key);
        inner
            .recorder
            .note(Kind::NoteChoke, address, f64::from(note.id));
        inner
            .recorder
            .note(Kind::NoteAt, address, f64::from(note.offset));
        inner.keys.change(note.key, note.offset, false);
    }

    /// The processor is given a modulation of a parameter at `offset`, which changes no value.
    pub(crate) fn modulate(&self, id: u32, offset: u32, amount: f64) {
        self.note(Kind::Modulation, id, amount);
        self.note(Kind::ModulationAt, id, f64::from(offset));
    }

    /// The processor is given a MIDI message.
    pub(crate) fn midi(&self, port: u16, data: [u8; 3], offset: u32) {
        let mut inner = self.lock();
        let packed = u32::from_be_bytes([0, data[0], data[1], data[2]]);
        inner
            .recorder
            .note(Kind::Midi, u32::from(port), f64::from(packed));
        inner.recorder.note(Kind::EventAt, 0, f64::from(offset));
    }

    /// The processor is given a System Exclusive message.
    pub(crate) fn sysex(&self, port: u16, bytes: &[u8], offset: u32) {
        let mut inner = self.lock();
        let length = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        inner
            .recorder
            .note(Kind::SysEx, u32::from(port), f64::from(length));
        for four in bytes[..bytes.len().min(SYSEX_RECORDED)].chunks(4) {
            let mut id = [0; 4];
            id[..four.len()].copy_from_slice(four);
            inner.recorder.note(
                Kind::SysExBytes,
                u32::from_le_bytes(id),
                f64::from(u8::try_from(four.len()).unwrap_or(4)),
            );
        }
        inner.recorder.note(Kind::EventAt, 0, f64::from(offset));
    }

    /// The processor is given an event for one note: a [`Kind::Expression`] or a [`Kind::Pressure`].
    pub(crate) fn record_note_event(
        &self,
        kind: Kind,
        (id, value): (u32, f64),
        (address, note): (u32, i32),
        offset: u32,
    ) {
        let mut inner = self.lock();
        inner.recorder.note(kind, id, value);
        inner
            .recorder
            .note(Kind::EventFor, address, f64::from(note));
        inner.recorder.note(Kind::EventAt, 0, f64::from(offset));
    }

    /// The processor is given a plain value at `offset`, which the transcript records as `received`.
    pub(crate) fn automate(&self, id: u32, offset: u32, received: f64, plain: f64) {
        self.note(Kind::ParamIn, id, received);
        self.note(Kind::ParamAt, id, f64::from(offset));
        let before = self.normalized(id);
        self.set_plain(id, plain);
        self.given(id, before);
        let mut inner = self.lock();
        inner.triggered |= id == spec::SCRIPT;
        if id == spec::GAIN && inner.level.len < CHANGES {
            let gain = spec::find(id).expect("the spec lists Gain");
            let now = gain.plain(inner.values[index(id)]);
            let at = inner.level.len;
            inner.level.changes[at] = (offset, now);
            inner.level.len += 1;
        }
    }

    /// What [`trigger::STALE_GAIN`] and [`trigger::OWN_GAIN`] make of a value just given to `id`, which read
    /// `before`.
    pub(crate) fn given(&self, id: u32, before: Option<f64>) {
        if id != spec::GAIN {
            return;
        }
        match self.trigger() {
            trigger::STALE_GAIN => self.lock().stale_gain = before,
            trigger::OWN_GAIN => self.set_normalized(id, trigger::OWN_GAIN_AT),
            _ => {}
        }
    }

    /// The processor is given a normalized value at `offset`.
    pub(crate) fn automate_normalized(&self, id: u32, offset: u32, normalized: f64) {
        if let Some(p) = spec::find(id) {
            self.automate(id, offset, normalized, p.plain(normalized));
        }
    }

    /// A host writes a normalized value; it lands as [`Core::set_plain`] lands the plain value it names.
    pub(crate) fn set_normalized(&self, id: u32, normalized: f64) {
        if let Some(p) = spec::find(id) {
            self.set_plain(id, p.plain(normalized));
        }
    }

    /// The unit's own meter reads `normalized`, which a host cannot write.
    #[cfg(target_os = "macos")]
    pub(crate) fn set_reading(&self, id: u32, normalized: f64) {
        if spec::find(id).is_some_and(|p| p.read_only) {
            self.lock().values[id as usize] = normalized;
        }
    }

    /// A host writes a plain value. A read-only or unknown parameter takes nothing; the others take the value
    /// clamped into range and, when stepped, snapped to a step.
    pub(crate) fn set_plain(&self, id: u32, plain: f64) {
        if let Some(p) = spec::find(id).filter(|p| !p.read_only) {
            self.lock().values[index(id)] = p.normalize(plain);
        }
    }

    /// A host switches an audio port, which the transcript records; false for a port the plugin does not have.
    pub(crate) fn set_port_active(&self, is_input: bool, port: u32, active: bool) -> bool {
        if port
            >= if is_input {
                2
            } else {
                1 + u32::from(self.second_output())
            }
        {
            return false;
        }
        let id = port + if is_input { 0 } else { 1 << 16 };
        self.lock()
            .recorder
            .note(Kind::PortActive, id, f64::from(u8::from(active)));
        true
    }

    /// A host switches the event bus each way has, which the transcript records; false for a bus the plugin does not
    /// have.
    pub(crate) fn set_event_bus_active(&self, is_input: bool, bus: u32, active: bool) -> bool {
        if bus != 0 {
            return false;
        }
        let id = bus + if is_input { 0 } else { 1 << 16 };
        self.lock()
            .recorder
            .note(Kind::EventBusActive, id, f64::from(u8::from(active)));
        true
    }

    /// The channels of the main port of a direction.
    pub(crate) fn main_channels(&self, is_input: bool) -> u32 {
        self.lock().main_channels[usize::from(!is_input)]
    }

    /// A host asks ports for channels, `(is_input, port, channels)`, which the transcript records whatever becomes of
    /// them. The requests are taken or not together: false when `offered` is (the caller found one it cannot express),
    /// for one the plugin does not offer (a main port takes mono or
    /// stereo, any other port only what it has) or when the script refuses; the script can also answer true and change
    /// nothing.
    pub(crate) fn request_layout(
        &self,
        requests: &[(bool, u32, u32)],
        fixed: &[u32],
        offered: bool,
    ) -> bool {
        let mut inner = self.lock();
        for &(is_input, port, channels) in requests {
            let id = port + if is_input { 0 } else { 1 << 16 };
            inner.recorder.note(Kind::Layout, id, f64::from(channels));
        }
        if !offered || inner.script.refuse_layout {
            return false;
        }
        if inner.script.ignore_layout {
            return true;
        }
        let mut next = inner.main_channels;
        for (&(is_input, port, channels), &has) in requests.iter().zip(fixed) {
            if port == 0 && (1..=2).contains(&channels) {
                next[usize::from(!is_input)] = channels;
            } else if channels != has {
                return false;
            }
        }
        inner.main_channels = next;
        true
    }

    /// Whether the plugin has its second output.
    pub(crate) fn second_output(&self) -> bool {
        self.lock().second_output
    }

    /// A host selects a port configuration: both main ports are asked for `channels` as by
    /// [`request_layout`](Self::request_layout), and when they are taken the second output is there or not.
    pub(crate) fn select_ports(&self, channels: u32, second_output: bool) -> bool {
        let asked = [true, false].map(|is_input| (is_input, 0, channels));
        let has = [true, false].map(|is_input| self.main_channels(is_input));
        if !self.request_layout(&asked, &has, true) {
            return false;
        }
        let mut inner = self.lock();
        if !inner.script.ignore_layout {
            inner.second_output = second_output;
        }
        true
    }

    /// Forgets the audio the plugin holds.
    pub(crate) fn clear_audio(&self) {
        let mut inner = self.lock();
        inner.delay = [([0.0; Mode::LATENCY as usize], 0); CHANNELS];
        inner.keys = Keys::default();
    }

    /// Renders one channel of the second output, in [`Mode::Tag`]: the main input's first channel less the channel's
    /// number from 1. In another mode it writes nothing.
    pub(crate) fn render_second<S: Sample>(&self, channel: usize, main: &[S], out: &mut [S]) {
        if self.script().mode != Mode::Tag {
            return;
        }
        let tag = S::from_f64(-((channel + 1) as f64));
        for (out, main) in out.iter_mut().zip(main) {
            *out = *main + tag;
        }
    }

    /// Renders one channel of the main output. `main` is the input channel of the same index, `aux` the aux input's
    /// first channel when it has one; all are `out.len()` long.
    pub(crate) fn render<S: Sample>(
        &self,
        channel: usize,
        main: &[S],
        aux: Option<&[S]>,
        out: &mut [S],
    ) {
        let mut inner = self.lock();
        match inner.script.mode {
            Mode::Tag => {
                let tag = S::from_u8(u8::try_from(channel + 1).unwrap_or(u8::MAX));
                for (i, (out, main)) in out.iter_mut().zip(main).enumerate() {
                    let aux = aux.map_or_else(S::default, |a| a[i]);
                    *out = *main + aux + tag;
                }
            }
            Mode::Delay => {
                if let Some((line, at)) = inner.delay.get_mut(channel) {
                    for (out, main) in out.iter_mut().zip(main) {
                        *out = S::from_f64(line[*at]);
                        line[*at] = (*main).into();
                        *at = (*at + 1) % line.len();
                    }
                }
            }
            Mode::Halve => {
                let half = S::half();
                for (out, main) in out.iter_mut().zip(main) {
                    *out = *main * half;
                }
            }
            Mode::Level => {
                let level = inner.level;
                let (mut value, mut next) = (level.start, 0);
                for (i, out) in out.iter_mut().enumerate() {
                    while next < level.len && level.changes[next].0 as usize <= i {
                        value = level.changes[next].1;
                        next += 1;
                    }
                    *out = S::from_f64(value);
                }
            }
            Mode::Notes => {
                let keys = inner.keys;
                let releases = inner.script.tail == Tail::Release;
                let (mut down, mut next) = (keys.start, 0);
                let mut release = keys.release;
                for (i, out) in out.iter_mut().enumerate() {
                    while next < keys.len && keys.changes[next].0 as usize <= i {
                        let (_, key, on) = keys.changes[next];
                        if on {
                            down |= 1 << key;
                            release = None;
                        } else {
                            let highest = down.checked_ilog2();
                            down &= !(1 << key);
                            if let Some(key) = highest.filter(|_| releases && down == 0) {
                                release = Some(Release { key, frames: 0 });
                            }
                        }
                        next += 1;
                    }
                    // The highest key down, plus 1000 for each channel after the first; zero with
                    // none down, but for a release, which fades from the last one.
                    let sound = |key: u32| f64::from(key) + 1000.0 * channel as f64;
                    let value = match (down.checked_ilog2(), &mut release) {
                        (Some(key), _) => sound(key),
                        (None, Some(gone)) if gone.frames < Tail::RELEASE_FRAMES => {
                            let left = Tail::RELEASE_FRAMES - gone.frames;
                            gone.frames += 1;
                            sound(gone.key) * f64::from(left) / f64::from(Tail::RELEASE_FRAMES)
                        }
                        _ => 0.0,
                    };
                    *out = S::from_f64(value);
                }
                inner.keys.left = release;
            }
            Mode::Silent | Mode::Emit | Mode::MidiNotes | Mode::Echo => {}
            Mode::Hang => loop {
                std::thread::park();
            },
        }
    }

    /// The object ends: the transcript says so, and the library keeps what it recorded for the objects that remain.
    pub(crate) fn terminate(&self) {
        let kinds = {
            let mut inner = self.lock();
            inner.recorder.note(Kind::Terminate, 0, 0.0);
            inner.recorder.records().iter().map(|r| r.kind).collect()
        };
        let mut ended = ENDED.lock().unwrap_or_else(PoisonError::into_inner);
        ended.push(Farewell {
            serial: self.serial,
            kinds,
        });
        if ended.len() > transcript::FAREWELLS {
            ended.remove(0);
        }
    }

    /// The state: the script word, the values and this object's transcript, and apart from it what the objects that
    /// ended recorded.
    /// `saved_for` is what the host said this save is for, as [`Saved::saved_for`].
    pub(crate) fn save(&self, saved_for: u32) -> Vec<u8> {
        let inner = self.lock();
        let farewells = ENDED.lock().unwrap_or_else(PoisonError::into_inner).clone();
        transcript::encode(&Saved {
            word: inner.script.word(),
            values: inner.values,
            dropped: inner.recorder.dropped(),
            records: inner.recorder.records().to_vec(),
            serial: self.serial,
            farewells,
            parents: editor::parents(),
            host_name: inner.host.0.clone(),
            host_version: inner.host.1.clone(),
            saved_for,
            loaded_for: inner.loaded_for,
        })
    }

    /// Records what the host said the state it has just loaded is for.
    pub(crate) fn loaded(&self, loaded_for: u32) {
        self.lock().loaded_for = loaded_for;
    }

    /// Restores a state: the script and the values, never the transcript; the call itself is recorded first.
    ///
    /// # Errors
    ///
    /// The blob is not a state of this plugin, or its script word is one this version does not know; nothing changes.
    pub(crate) fn restore(&self, bytes: &[u8]) -> Result<(), Refused> {
        self.restore_as(Kind::Restore, bytes)
    }

    /// [`Core::restore`] for a host call the transcript names `kind`.
    ///
    /// # Errors
    ///
    /// As [`Core::restore`].
    pub(crate) fn restore_as(&self, kind: Kind, bytes: &[u8]) -> Result<(), Refused> {
        let saved = transcript::parse(bytes).map_err(|_| Refused::Malformed)?;
        let script = Script::from_word(saved.word).ok_or(Refused::UnknownScript)?;
        if saved.values.iter().any(|v| !v.is_finite()) {
            return Err(Refused::NotFinite);
        }
        let mut inner = self.lock();
        inner
            .recorder
            .note(kind, u32::try_from(bytes.len()).unwrap_or(u32::MAX), 0.0);
        inner.script = script;
        for (i, p) in spec::PARAMS.iter().enumerate() {
            if !p.read_only {
                inner.values[i] = saved.values[i].clamp(0.0, 1.0);
            }
        }
        Ok(())
    }
}

/// Why a restore changed nothing.
#[derive(Debug)]
pub(crate) enum Refused {
    /// Not a blob of this plugin's format.
    Malformed,
    /// A script word with an unknown mode or tail.
    UnknownScript,
    /// A parameter value that is NaN or infinite.
    NotFinite,
}

/// A parameter's index in the values: ids are positions.
fn index(id: u32) -> usize {
    id as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{CAPACITY, Record};

    fn blob(word: u32, values: [f64; spec::COUNT]) -> Vec<u8> {
        transcript::encode(&Saved {
            word,
            values,
            ..Saved::default()
        })
    }

    #[test]
    fn a_write_snaps_clamps_and_skips_read_only() {
        let core = Core::new();
        assert_eq!(core.plain(spec::GAIN), Some(-6.0));
        core.set_plain(spec::MODE, 1.6);
        core.set_plain(spec::GAIN, 5.0);
        core.set_plain(spec::METER, 0.7);
        core.set_plain(99, 1.0);
        assert_eq!(core.plain(spec::MODE), Some(2.0));
        assert_eq!(core.plain(spec::GAIN), Some(0.0));
        assert_eq!(core.plain(spec::METER), Some(0.0));
        assert_eq!(core.plain(99), None);
    }

    #[test]
    fn gain_and_tone_map_as_documented() {
        let gain = spec::find(spec::GAIN).unwrap();
        assert!((gain.plain(0.25) + 9.0).abs() < 1e-12);
        assert!((gain.normalize(-9.0) - 0.25).abs() < 1e-12);
        let tone = spec::find(spec::TONE).unwrap();
        assert!((tone.plain(0.0) - 20000.0).abs() < 1e-9);
        assert!((tone.plain(1.0) - 20.0).abs() < 1e-9);
        assert!((tone.plain(0.5) - 632.455_532_033_675_9).abs() < 1e-9);
        assert!((tone.normalize(20.0) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn a_state_restores_into_a_second_core() {
        let first = Core::new();
        let values = [0.25, 2.0 / 3.0, 0.0, 0.5, 0.0, 0.75];
        first.restore(&blob(0x11, values)).unwrap();
        let second = Core::new();
        second.restore(&first.save(0)).unwrap();
        let saved = transcript::parse(&second.save(0)).unwrap();
        assert_eq!((saved.word, saved.values), (0x11, values));
        // Init was never noted here: the second core holds its own restore only, not the first's.
        let kinds: Vec<_> = saved.records.iter().map(|r| r.kind).collect();
        assert_eq!(kinds, [Kind::Restore]);
    }

    #[test]
    fn a_refused_state_changes_nothing() {
        let core = Core::new();
        core.restore(&blob(0x01, [0.25; 6])).unwrap();
        // Modes 10 and 15 are unknown to the word.
        for word in [0x0A, u32::MAX] {
            assert!(
                core.restore(&blob(word, [0.75; 6])).is_err(),
                "word {word:#x}"
            );
        }
        let good = blob(0, [0.5; 6]);
        assert!(core.restore(&good[..good.len() - 1]).is_err());
        assert!(core.restore(&blob(0, [f64::NAN; 6])).is_err());
        let saved = transcript::parse(&core.save(0)).unwrap();
        assert_eq!((saved.word, saved.values[0]), (0x01, 0.25));
    }

    #[test]
    fn the_script_word_names_the_latency_and_the_tail() {
        let delay = Script::from_word(0x11).unwrap();
        assert_eq!(
            (delay.latency(), delay.tail_frames()),
            (137, i32::MAX as u32)
        );
        let past = Script::from_word(0x20).unwrap();
        assert_eq!((past.latency(), past.tail_frames()), (0, 61 * 48_000));
        assert_eq!(Script::default().tail_frames(), 8191);
        assert_eq!(Script::from_word(0x33).unwrap().tail_frames(), 0);
        assert!(Script::from_word(0x40).unwrap().refuse_activate);
        for word in [
            0x00,
            0x11,
            0x24,
            0x44,
            0x80,
            0x100,
            0x200,
            0x400,
            0x800,
            0x1000,
            0x2000,
            0x40000,
            0x7fffc0,
            0x05,
            0x8000_0000,
        ] {
            assert_eq!(Script::from_word(word).unwrap().word(), word);
        }
    }

    #[test]
    fn a_full_transcript_counts_what_it_could_not_hold() {
        let core = Core::new();
        for _ in 0..CAPACITY + 77 {
            core.note(Kind::Reset, 0, 0.0);
        }
        let saved = transcript::parse(&core.save(0)).unwrap();
        assert_eq!((saved.records.len(), saved.dropped), (CAPACITY, 77));
        assert_eq!(
            saved.records[0],
            Record {
                kind: Kind::Reset,
                id: 0,
                value: 0.0
            }
        );
    }

    #[test]
    fn the_script_word_names_what_the_plugin_takes() {
        let both = Script::from_word(0x3000).unwrap();
        assert!(both.no_f64 && both.refuse_deactivate);
        let no_f64 = Script::from_word(0x1000).unwrap();
        assert!(no_f64.no_f64 && !no_f64.refuse_deactivate);
        assert!(Script::from_word(0x8000_0000).unwrap().second_note_input);
    }

    #[test]
    fn an_ended_object_is_remembered_apart() {
        let ended = Core::new();
        ended.note(Kind::Init, 0, 0.0);
        ended.note(Kind::Activate, 512, 48_000.0);
        ended.note(Kind::Deactivate, 0, 0.0);
        let serial = transcript::parse(&ended.save(0)).unwrap().serial;
        ended.terminate();
        let saved = transcript::parse(&Core::new().save(0)).unwrap();
        assert_ne!(saved.serial, serial);
        assert_eq!(
            saved.farewell(serial),
            Some(
                &[
                    Kind::Init,
                    Kind::Activate,
                    Kind::Deactivate,
                    Kind::Terminate
                ][..]
            )
        );
        assert_eq!(saved.records, []);
    }

    #[test]
    fn only_the_main_ports_change_layout() {
        let core = Core::new();
        assert!(core.request_layout(&[(true, 0, 1), (true, 1, 1)], &[2, 1], true));
        assert_eq!(
            (core.main_channels(true), core.main_channels(false)),
            (1, 2)
        );
        // The aux input takes only what it has, and a failed request changes none of the others.
        assert!(!core.request_layout(&[(false, 0, 1), (true, 1, 2)], &[2, 1], true));
        assert_eq!(core.main_channels(false), 2);
    }

    #[test]
    fn a_port_switch_is_recorded_and_a_missing_port_is_refused() {
        let core = Core::new();
        assert!(core.set_port_active(true, 1, true));
        assert!(core.set_port_active(false, 0, false));
        assert!(!core.set_port_active(true, 2, true));
        let saved = transcript::parse(&core.save(0)).unwrap();
        let seen: Vec<_> = saved
            .of(Kind::PortActive)
            .map(|r| (r.id, r.value))
            .collect();
        assert_eq!(seen, [(1, 1.0), (65536, 0.0)]);
    }
}
