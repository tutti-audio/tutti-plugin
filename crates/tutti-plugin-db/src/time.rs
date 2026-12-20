use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// A wall-clock instant as a fact a record holds: whole seconds since the Unix epoch and the nanoseconds past them.
///
/// `nanos` is below a billion, also before the epoch (where `secs` is the floor): the derived order is the time
/// order. A plain pair of integers, so every serde format reads it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "RawTimestamp"))]
pub struct Timestamp {
    /// Seconds since 1970-01-01T00:00:00Z, rounded toward the past.
    pub secs: i64,
    /// Nanoseconds past `secs`, below 1_000_000_000.
    pub nanos: u32,
}

/// What a document holds of a [`Timestamp`], before `nanos` is checked.
#[cfg(feature = "serde")]
#[derive(Deserialize)]
struct RawTimestamp {
    secs: i64,
    nanos: u32,
}

#[cfg(feature = "serde")]
impl TryFrom<RawTimestamp> for Timestamp {
    type Error = String;

    fn try_from(raw: RawTimestamp) -> Result<Self, String> {
        if raw.nanos < 1_000_000_000 {
            Ok(Timestamp {
                secs: raw.secs,
                nanos: raw.nanos,
            })
        } else {
            Err(format!("nanos must be below 1000000000, not {}", raw.nanos))
        }
    }
}

/// The time as the OS's `SystemTime` holds it, so the resolution is the OS's: 100 ns on Windows, 1 ns on Linux, 1 µs
/// or finer on macOS.
impl From<SystemTime> for Timestamp {
    fn from(time: SystemTime) -> Self {
        match time.duration_since(UNIX_EPOCH) {
            Ok(since) => Timestamp {
                secs: saturating_secs(since.as_secs()),
                nanos: since.subsec_nanos(),
            },
            Err(before) => {
                let before = before.duration();
                let secs = -saturating_secs(before.as_secs());
                match before.subsec_nanos() {
                    0 => Timestamp { secs, nanos: 0 },
                    nanos => Timestamp {
                        secs: secs - 1,
                        nanos: 1_000_000_000 - nanos,
                    },
                }
            }
        }
    }
}

fn saturating_secs(secs: u64) -> i64 {
    i64::try_from(secs).unwrap_or(i64::MAX)
}
