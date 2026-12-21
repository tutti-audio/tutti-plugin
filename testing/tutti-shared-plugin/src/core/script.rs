//! The script word: the configuration a state carries.
//!
//! One `u32` in the state, bits `0..=3` the render [`Mode`] (0 Tag, 1 Delay, 2 Level, 3 Notes, 4 Silent), bits
//! `4..=5` the [`Tail`] (0 default, 1 infinite, 2 past the cap), bit 6 refuses `activate`; every other bit is
//! reserved and a word that sets one is refused, so a test that scripts the plugin with a word this version does not
//! know fails instead of running unconfigured.

/// What a block renders (no format renders yet; the word already carries the choice).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// `out = in + tag(bus, channel)`.
    Tag,
    /// Like `Tag`, delayed by [`Mode::LATENCY`] frames, which the plugin reports.
    Delay,
    /// `out = gain at sample i`.
    Level,
    /// `key + 1000 c` while held.
    Notes,
    /// Writes nothing.
    Silent,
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
}

impl Tail {
    pub(crate) const DEFAULT_FRAMES: u32 = 8191;
    pub(crate) const PAST_CAP_FRAMES: u32 = 61 * 48_000;
}

/// The decoded script word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Script {
    pub(crate) mode: Mode,
    pub(crate) tail: Tail,
    /// `activate` answers false.
    pub(crate) refuse_activate: bool,
}

impl Default for Script {
    fn default() -> Self {
        Script {
            mode: Mode::Tag,
            tail: Tail::Default,
            refuse_activate: false,
        }
    }
}

impl Script {
    /// The script a word names; `None` for a word with an unknown mode, tail or reserved bit.
    pub(crate) fn from_word(word: u32) -> Option<Script> {
        let mode = match word & 0xf {
            0 => Mode::Tag,
            1 => Mode::Delay,
            2 => Mode::Level,
            3 => Mode::Notes,
            4 => Mode::Silent,
            _ => return None,
        };
        let tail = match (word >> 4) & 0x3 {
            0 => Tail::Default,
            1 => Tail::Infinite,
            2 => Tail::PastCap,
            _ => return None,
        };
        (word >> 7 == 0).then_some(Script {
            mode,
            tail,
            refuse_activate: word & 0x40 != 0,
        })
    }

    /// The word that names this script.
    pub(crate) fn word(self) -> u32 {
        let mode = self.mode as u32;
        let tail = self.tail as u32;
        mode | tail << 4 | u32::from(self.refuse_activate) << 6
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
        }
    }
}
