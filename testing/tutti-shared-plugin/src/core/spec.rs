//! What the plugin declares, the same in every format.
//!
//! Parameters (ids identical in every format; the state holds each value normalized, `n` in `0..=1`):
//!
//! | id | name | group | plain range (default) | flags |
//! |---|---|---|---|---|
//! | 0 | Gain | | `-12..=0` dB (`-6`); `n = 0.25` is `-9` | automatable, modulatable (CLAP) |
//! | 1 | Mode | | `0..=3` stepped (`0`) | automatable |
//! | 2 | Meter | | `0..=1` (`0`) | read-only, modulatable (CLAP) |
//! | 3 | Hidden | | `0..=1` (`0`) | hidden |
//! | 4 | Script | | `0..=255` stepped (`0`) | hidden, automatable |
//! | 5 | Tone | `Voices/Filter` | CLAP `20..=20000` (`632.455`): `plain = 20000 * 1000^(-n)` | automatable |
//!
//! `Script`'s value also names what the plugin tells its host (`core::trigger`).
//!
//! `Tone` is the one parameter whose plain domain is not linear in `n` (a decreasing log map); VST 3 answers it
//! from its plain-conversion calls and CLAP declares the plain range. Ports: main stereo input and output, an
//! aux mono input (VST 3 marks it not default-active; CLAP has no such flag, so a CLAP port is active until a host
//! switches it), one note input and one note output.
//!
//! VST 3's controller maps MIDI controllers to parameters (`IMidiMapping`), by event input bus, channel and controller
//! number (128 is channel pressure, 129 pitch bend); it names no other:
//!
//! | bus | channel | controller | parameter |
//! |---|---|---|---|
//! | 0 | 0 | 74 | Gain |
//! | 0 | 1 | 74 | Tone |
//! | 1 | 0 | 74 | Mode |
//! | 0 | 0 | 129 | Tone |
//! | 0 | 0 | 128 | Mode |
//! | 0 | 0 | 1 | Hidden (hidden) |
//! | 0 | 0 | 2 | Meter (read-only) |
//! | 0 | 0 | 3 | 99, which is no parameter |
//! | 0 | 15 | 0 | Gain |
//!
//! Bus 1 is there only under script bit 31.

/// The CLAP plugin id.
pub const CLAP_ID: &str = "tutti.shared";

pub(crate) const GAIN: u32 = 0;
pub(crate) const MODE: u32 = 1;
pub(crate) const METER: u32 = 2;
pub(crate) const HIDDEN: u32 = 3;
pub(crate) const SCRIPT: u32 = 4;
pub(crate) const TONE: u32 = 5;

/// How many parameters there are: the length of the values a state holds.
pub(crate) const COUNT: usize = 6;

/// What a parameter does to a host.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Param {
    pub(crate) id: u32,
    pub(crate) name: &'static str,
    /// The `/`-separated group path, empty at the root.
    pub(crate) group: &'static str,
    pub(crate) min: f64,
    pub(crate) max: f64,
    pub(crate) default: f64,
    pub(crate) stepped: bool,
    pub(crate) hidden: bool,
    pub(crate) read_only: bool,
    pub(crate) automatable: bool,
    /// CLAP only: VST 3 has no modulation.
    pub(crate) modulatable: bool,
}

const fn param(id: u32, name: &'static str, min: f64, max: f64, default: f64) -> Param {
    Param {
        id,
        name,
        group: "",
        min,
        max,
        default,
        stepped: false,
        hidden: false,
        read_only: false,
        automatable: false,
        modulatable: false,
    }
}

/// The parameters, in the order the plugin lists them.
pub(crate) const PARAMS: [Param; COUNT] = [
    Param {
        automatable: true,
        modulatable: true,
        ..param(GAIN, "Gain", -12.0, 0.0, -6.0)
    },
    Param {
        stepped: true,
        automatable: true,
        ..param(MODE, "Mode", 0.0, 3.0, 0.0)
    },
    Param {
        read_only: true,
        modulatable: true,
        ..param(METER, "Meter", 0.0, 1.0, 0.0)
    },
    Param {
        hidden: true,
        ..param(HIDDEN, "Hidden", 0.0, 1.0, 0.0)
    },
    Param {
        stepped: true,
        hidden: true,
        automatable: true,
        ..param(SCRIPT, "Script", 0.0, 255.0, 0.0)
    },
    Param {
        group: "Voices/Filter",
        automatable: true,
        ..param(TONE, "Tone", 20.0, 20000.0, 632.455_532_033_675_9)
    },
];

/// The parameter id VST 3's controller maps `controller` on `channel` of event input `bus` to.
pub(crate) fn mapped(bus: i32, channel: i16, controller: i16) -> Option<u32> {
    Some(match (bus, channel, controller) {
        (0, 0, 74) | (0, 15, 0) => GAIN,
        (0, 1, 74) | (0, 0, 129) => TONE,
        (1, 0, 74) | (0, 0, 128) => MODE,
        (0, 0, 1) => HIDDEN,
        (0, 0, 2) => METER,
        (0, 0, 64) => TONE,
        (0, 0, 3) => 99,
        _ => return None,
    })
}

/// [`mapped`] once the mapping has changed: one controller moved, one is new, and the rest are gone.
pub(crate) fn remapped(bus: i32, channel: i16, controller: i16) -> Option<u32> {
    match (bus, channel, controller) {
        (0, 0, 74) => Some(TONE),
        (0, 0, 75) => Some(MODE),
        _ => None,
    }
}

/// The parameter with this id.
pub(crate) fn find(id: u32) -> Option<&'static Param> {
    PARAMS.iter().find(|p| p.id == id)
}

impl Param {
    /// The plain value at normalized `n`.
    pub(crate) fn plain(&self, n: f64) -> f64 {
        if self.id == TONE {
            self.max * (self.max / self.min).powf(-n)
        } else {
            self.min + (self.max - self.min) * n
        }
    }

    /// The normalized value of a plain one, clamped into `0..=1` and, for a stepped parameter, snapped to a step.
    pub(crate) fn normalize(&self, plain: f64) -> f64 {
        let plain = if self.stepped { plain.round() } else { plain };
        let n = if self.id == TONE {
            -(plain / self.max).ln() / (self.max / self.min).ln()
        } else {
            (plain - self.min) / (self.max - self.min)
        };
        if n.is_nan() { 0.0 } else { n.clamp(0.0, 1.0) }
    }

    /// The default, normalized.
    pub(crate) fn default_normalized(&self) -> f64 {
        self.normalize(self.default)
    }
}

/// What the CLAP plugin logs from `destroy` when its script says so.
pub(crate) const LAST_MESSAGE: &std::ffi::CStr = c"tutti.shared is destroyed";
