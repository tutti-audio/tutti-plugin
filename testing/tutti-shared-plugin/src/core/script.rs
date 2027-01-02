//! The script word: the configuration a state carries.
//!
//! One `u32` in the state, bits `0..=3` the render [`Mode`] (0 Tag, 1 Delay, 2 Level, 3 Notes, 4 Silent, 5 Halve, 6 Emit, 7 MidiNotes, 8 Hang, 9 Echo), bits
//! `4..=5` the [`Tail`] (0 default, 1 infinite, 2 past the cap, 3 none with a release), bit 6 refuses `activate`, bits `7..=11` change
//! what the plugin declares of itself and bits `12..=28` what it takes and answers (see [`Script`]); bits `29..=30` are CLAP notes (see [`Script`]) and bit 31 is VST 3's second note input (see [`Script`]). A word with an unknown mode is
//! refused, so a test that scripts the plugin with a word this version does not know fails instead of running
//! unconfigured.

/// What a block renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// `out[c][i] = main[c][i] + aux[0][i] + (c + 1)`; the aux is added when its port has channels, and a host gives
    /// an inactive one silence.
    Tag,
    /// `out[c][i] = main[c][i - LATENCY]`, zero before the start, the latency the plugin reports.
    Delay,
    /// `out[c][i]` = the `Gain` in effect at sample `i`, as its plain value in dB.
    Level,
    /// `key + 1000 c` while held.
    Notes,
    /// Writes nothing.
    Silent,
    /// `out[c][i] = main[c][i] * 0.5`, the half behind a black box: a tiny input gives a subnormal result unless the
    /// calling thread flushes denormals to zero.
    Halve,
    /// Writes no audio, and each block writes the output events and parameter values of the format's `emit_events`.
    Emit,
    /// Writes no audio, and each block of a CLAP plugin writes notes as MIDI messages (`emit_midi_notes`). VST 3 has
    /// no such message: its block writes no event.
    MidiNotes,
    /// Never returns from a block. A host stops waiting, and the process has to be ended.
    Hang,
    /// Writes no audio, and plays notes of its own: each note on and off of the input comes out an octave up, on its
    /// frame.
    Echo,
}

impl Mode {
    /// The frames `Delay` reports as latency.
    pub(crate) const LATENCY: u32 = 137;
}

/// The tail the plugin reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tail {
    /// [`Tail::DEFAULT_FRAMES`].
    Default,
    /// Infinite: `i32::MAX`, CLAP's marker.
    Infinite,
    /// A finite 61 s at 48 kHz.
    PastCap,
    /// A reported tail of 0, and a release all the same: [`Mode::Notes`] fades out over
    /// [`Tail::RELEASE_FRAMES`] after the last key goes up, as instruments do.
    Release,
}

impl Tail {
    pub(crate) const DEFAULT_FRAMES: u32 = 8191;
    pub(crate) const PAST_CAP_FRAMES: u32 = 61 * 48_000;
    pub(crate) const RELEASE_FRAMES: u32 = 1024;
}

/// The decoded script word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Script {
    pub(crate) mode: Mode,
    pub(crate) tail: Tail,
    /// `activate` answers false.
    pub(crate) refuse_activate: bool,
    /// Bit 7: the parameter `Mode` is declared unreadable: CLAP gives it a step span of 3.5, which is no whole number
    /// of steps; VST 3 gives it a negative step count.
    pub(crate) malformed_param: bool,
    /// Bit 8: the aux input declares 3 channels in a layout no named map holds: CLAP a port type of its own, VST 3 the
    /// speakers Lcs, Rcs and Bfl.
    pub(crate) odd_aux: bool,
    /// Bit 9: the aux input cannot be read: CLAP gives it `CLAP_INVALID_ID`, VST 3 refuses its bus info.
    pub(crate) bad_aux: bool,
    /// Bit 10 (CLAP only; VST 3 has no port type): the aux input declares no port type.
    pub(crate) untyped_aux: bool,
    /// Bit 11 (VST 3 only): the plain conversions of a stepped parameter are the identity, as some plugins' are.
    pub(crate) identity_plain: bool,
    /// Bit 12: the plugin does not process 64-bit samples: CLAP's audio ports do not flag 64-bit support, VST 3's
    /// `canProcessSampleSize` says no to `kSample64`.
    pub(crate) no_f64: bool,
    /// Bit 13 (VST 3 only; CLAP's `deactivate` answers nothing): `setActive(false)` is refused.
    pub(crate) refuse_deactivate: bool,
    /// Bit 14: a request for another layout is refused: CLAP's `can_apply_configuration` and `apply_configuration`
    /// say no, VST 3's `setBusArrangements` says `kResultFalse`.
    pub(crate) refuse_layout: bool,
    /// Bit 15: a request for another layout is answered yes and nothing changes.
    pub(crate) ignore_layout: bool,
    /// Bit 16 (CLAP only): the plugin has no `configurable-audio-ports` extension.
    pub(crate) fixed_layout: bool,
    /// Bit 17 (VST 3 only): the aux input declares no channels and `getBusArrangement` answers no speakers for it.
    pub(crate) empty_aux: bool,
    /// Bit 18: `process` fails: CLAP answers `CLAP_PROCESS_ERROR`, VST 3 `kResultFalse`. VST 3 also answers
    /// `kResultFalse` to `setProcessing(false)`, and keeps its audio.
    pub(crate) refuse_process: bool,
    /// Bit 19, CLAP only: each block asks the host for a main-thread call (`request_callback`).
    pub(crate) call_host: bool,
    /// Bit 20: each block writes three points of the first parameter, at offsets 0, 1 and 2.
    pub(crate) emit_output: bool,
    /// Bit 21, CLAP only: the aux input does not take 64-bit audio.
    pub(crate) aux_no_f64: bool,
    /// Bit 22, CLAP only: `clap.render` refuses the offline mode.
    pub(crate) refuse_offline: bool,
    /// Bit 23, CLAP only: `destroy` logs [`LAST_MESSAGE`](super::spec::LAST_MESSAGE) through `clap.log`, as a warning.
    pub(crate) log_at_destroy: bool,
    /// Bit 24: the parameter `Gain` reports a value past its range, 1.5 normalized (plain 6 dB).
    pub(crate) high_value: bool,
    /// Bit 25: the parameter `Gain` reports NaN.
    pub(crate) nan_value: bool,
    /// Bit 26: the text of `Tone` and, in VST 3, the plain value at 0.5 are read as 40000, past its range.
    pub(crate) wild_tone: bool,
    /// Bit 27. CLAP: `Hidden` is declared from 0.5 to 0.5. VST 3 (it has no plain range): the plugin does not
    /// process 32-bit samples.
    pub(crate) flat_hidden: bool,
    /// Bit 28: `Gain` is not automatable.
    pub(crate) manual_gain: bool,
    /// Bit 29, CLAP only (VST 3 has no note end): each block ends every note it was told to start, with
    /// `CLAP_EVENT_NOTE_END`.
    pub(crate) end_notes: bool,
    /// Bit 30, CLAP only: the note input port takes MIDI alone, not CLAP note events.
    pub(crate) midi_notes_only: bool,
    /// Bit 31, VST 3 only: a second event input bus, of 16 channels, which the MIDI mapping names too.
    pub(crate) second_note_input: bool,
}

impl Default for Script {
    fn default() -> Self {
        Script {
            mode: Mode::Tag,
            tail: Tail::Default,
            refuse_activate: false,
            malformed_param: false,
            odd_aux: false,
            bad_aux: false,
            untyped_aux: false,
            identity_plain: false,
            no_f64: false,
            refuse_deactivate: false,
            refuse_layout: false,
            ignore_layout: false,
            fixed_layout: false,
            empty_aux: false,
            refuse_process: false,
            call_host: false,
            emit_output: false,
            aux_no_f64: false,
            refuse_offline: false,
            log_at_destroy: false,
            high_value: false,
            nan_value: false,
            wild_tone: false,
            flat_hidden: false,
            manual_gain: false,
            end_notes: false,
            midi_notes_only: false,
            second_note_input: false,
        }
    }
}

impl Script {
    /// The script a word names; `None` for a word with an unknown mode or tail.
    pub(crate) fn from_word(word: u32) -> Option<Script> {
        let mode = match word & 0xf {
            0 => Mode::Tag,
            1 => Mode::Delay,
            2 => Mode::Level,
            3 => Mode::Notes,
            4 => Mode::Silent,
            5 => Mode::Halve,
            6 => Mode::Emit,
            7 => Mode::MidiNotes,
            8 => Mode::Hang,
            9 => Mode::Echo,
            _ => return None,
        };
        let tail = match (word >> 4) & 0x3 {
            0 => Tail::Default,
            1 => Tail::Infinite,
            2 => Tail::PastCap,
            _ => Tail::Release,
        };
        let bit = |n: u32| word & (1 << n) != 0;
        Some(Script {
            mode,
            tail,
            refuse_activate: bit(6),
            malformed_param: bit(7),
            odd_aux: bit(8),
            bad_aux: bit(9),
            untyped_aux: bit(10),
            identity_plain: bit(11),
            no_f64: bit(12),
            refuse_deactivate: bit(13),
            refuse_layout: bit(14),
            ignore_layout: bit(15),
            fixed_layout: bit(16),
            empty_aux: bit(17),
            refuse_process: bit(18),
            call_host: bit(19),
            emit_output: bit(20),
            aux_no_f64: bit(21),
            refuse_offline: bit(22),
            log_at_destroy: bit(23),
            high_value: bit(24),
            nan_value: bit(25),
            wild_tone: bit(26),
            flat_hidden: bit(27),
            manual_gain: bit(28),
            end_notes: bit(29),
            midi_notes_only: bit(30),
            second_note_input: bit(31),
        })
    }

    /// The word that names this script.
    pub(crate) fn word(self) -> u32 {
        let mode = self.mode as u32;
        let tail = self.tail as u32;
        let flags = [
            self.refuse_activate,
            self.malformed_param,
            self.odd_aux,
            self.bad_aux,
            self.untyped_aux,
            self.identity_plain,
            self.no_f64,
            self.refuse_deactivate,
            self.refuse_layout,
            self.ignore_layout,
            self.fixed_layout,
            self.empty_aux,
            self.refuse_process,
            self.call_host,
            self.emit_output,
            self.aux_no_f64,
            self.refuse_offline,
            self.log_at_destroy,
            self.high_value,
            self.nan_value,
            self.wild_tone,
            self.flat_hidden,
            self.manual_gain,
            self.end_notes,
            self.midi_notes_only,
            self.second_note_input,
        ];
        let flags = flags
            .iter()
            .enumerate()
            .fold(0, |word, (i, &on)| word | u32::from(on) << (6 + i));
        mode | tail << 4 | flags
    }

    /// The latency the plugin reports.
    pub(crate) fn latency(self) -> u32 {
        if self.mode == Mode::Delay {
            Mode::LATENCY
        } else {
            0
        }
    }

    /// The tail the plugin reports, in frames.
    pub(crate) fn tail_frames(self) -> u32 {
        match self.tail {
            Tail::Default => Tail::DEFAULT_FRAMES,
            Tail::Infinite => i32::MAX as u32,
            Tail::PastCap => Tail::PAST_CAP_FRAMES,
            Tail::Release => 0,
        }
    }
}
