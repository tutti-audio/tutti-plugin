use std::fmt;
use std::time::Duration;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::{AttemptId, Timestamp};

/// Under which condition an attempt ran: a value, not a mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Lane {
    /// Among other attempts running at once.
    #[default]
    Shared,
    /// With no other attempt running.
    Alone,
}

/// What one attempt showed: the evidence a [`Failure`] or a [`Note::Suspect`] is built from.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Observation {
    /// The attempt that saw it.
    pub attempt: AttemptId,
    /// When the attempt started.
    pub at: Timestamp,
    /// What it saw.
    pub kind: FailureKind,
    /// The condition the attempt ran under.
    pub lane: Lane,
}

/// A file with no listing, and why: what was observed and by which attempts, not whose fault it is.
///
/// Everything a scanner's accounting needs is in the row, so folding one attempt's observation twice is the
/// identity ([`FileRecord::contains_attempt`](crate::FileRecord::contains_attempt)). The fingerprint and times are
/// those read before the attempt started.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Failure {
    /// What the failure is.
    pub kind: FailureKind,
    /// When the first attempt at this fingerprint started.
    pub first: Timestamp,
    /// When the latest attempt started.
    pub last: Timestamp,
    /// The attempts at this fingerprint: monotone, never reset by a change of kind.
    pub attempts: u32,
    /// The latest observations at this fingerprint, oldest first. Their number is capped by the writer.
    pub seen: Vec<Observation>,
    /// The cause's text, for a human; at most 1 KiB, written once by the describer.
    pub message: Option<String>,
}

/// What went wrong with a plugin file.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum FailureKind {
    /// The process of an attempt ended abnormally by itself.
    Crashed(Crash),
    /// The attempt did not finish within `limit`.
    TimedOut {
        /// The limit the attempt ran with.
        limit: Duration,
    },
    /// The process ended from outside, or the observer did.
    Interrupted(Interruption),
    /// The module's initialisation (`init`, `ModuleEntry`) returned false.
    Refused,
    /// The OS would not load it (macOS: "library load disallowed by system policy", a quarantined or unapproved
    /// bundle). Never the plugin's fault.
    SystemRefused,
    /// The plugin side breaks its format's spec.
    Malformed(MalformedKind),
    /// The host cannot use it (a newer CLAP major, say): not a spec violation.
    Incompatible,
    /// The loader or the file system answered; not the plugin.
    Io(IoKind),
}

/// How an attempt's process crashed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Crash {
    /// Killed by a signal (the number is the OS's).
    Signal(i32),
    /// Exited with this status, `0` without a result included.
    Exit(i32),
    /// Panicked.
    Panic,
}

/// How an attempt's process was interrupted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Interruption {
    /// Ended by a signal sent from outside.
    Signal(i32),
    /// Ended, cause unknown (a power cut, a logout, a crash of the observer).
    Unknown,
}

/// How a plugin breaks its format's spec.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum MalformedKind {
    /// The file has no plugin entry or factory.
    NotAPlugin,
    /// A descriptor or class record is invalid.
    Descriptor,
    /// One id appears twice in one file.
    DuplicateId,
    /// The file lists no plugin.
    Empty,
    /// The bundle holds no module for this OS and architecture.
    NoModule,
}

/// What kind of I/O error the loader or the file system answered with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum IoKind {
    /// The file or a library it needs is missing.
    NotFound,
    /// Access was refused.
    PermissionDenied,
    /// Anything else.
    Other,
}

/// A fact about a file's current fingerprint that did not undo a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Note {
    /// An unconfirmed crash, timeout or interruption streak on a listed file.
    Suspect(Vec<Observation>),
    /// The result was written, then the module hung while unloading.
    UnloadHung {
        /// The attempt that saw it.
        attempt: AttemptId,
    },
    /// The result was written, then the module crashed while unloading.
    UnloadCrashed {
        /// The attempt that saw it.
        attempt: AttemptId,
    },
    /// An entry of the file's factory that the file failed to describe and the listing leaves out; the file's other
    /// plugins are listed.
    Skipped {
        /// The entry's place in the factory: a CLAP descriptor's index, a VST 3 class's index among all its classes.
        index: u32,
        /// Why it was left out.
        kind: FailureKind,
        /// What the binding said, for a person.
        message: String,
    },
}

impl fmt::Display for FailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FailureKind::Crashed(Crash::Signal(n)) => write!(f, "crashed (signal {n})"),
            FailureKind::Crashed(Crash::Exit(n)) => write!(f, "crashed (exit status {n})"),
            FailureKind::Crashed(Crash::Panic) => f.write_str("crashed (panic)"),
            FailureKind::TimedOut { limit } => write!(f, "did not finish within {limit:?}"),
            FailureKind::Interrupted(Interruption::Signal(n)) => {
                write!(f, "interrupted (signal {n})")
            }
            FailureKind::Interrupted(Interruption::Unknown) => f.write_str("interrupted"),
            FailureKind::Refused => f.write_str("refused to initialise"),
            FailureKind::SystemRefused => f.write_str("the system refused to load it"),
            FailureKind::Malformed(MalformedKind::NotAPlugin) => {
                f.write_str("not a plugin: no entry point or factory")
            }
            FailureKind::Malformed(MalformedKind::Descriptor) => {
                f.write_str("a plugin descriptor is invalid")
            }
            FailureKind::Malformed(MalformedKind::DuplicateId) => {
                f.write_str("one id appears twice")
            }
            FailureKind::Malformed(MalformedKind::Empty) => f.write_str("lists no plugin"),
            FailureKind::Malformed(MalformedKind::NoModule) => {
                f.write_str("holds no module for this system")
            }
            FailureKind::Incompatible => f.write_str("incompatible with this host"),
            FailureKind::Io(IoKind::NotFound) => f.write_str("a file it needs was not found"),
            FailureKind::Io(IoKind::PermissionDenied) => f.write_str("permission denied"),
            FailureKind::Io(IoKind::Other) => f.write_str("could not be read"),
        }
    }
}
