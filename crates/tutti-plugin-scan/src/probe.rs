use std::error::Error;
use std::fmt;
use std::time::Duration;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};
use tutti_plugin_db::{AttemptId, Contents, FailureKind, PluginFile, Timestamp};

/// What is read before one attempt at a file starts: the attempt's id and the file as it looked then.
///
/// The fingerprint a record ends up with is this one, never one read after the attempt (a file replaced while a
/// plugin loaded must not take the old listing's place).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Attempt {
    /// The attempt.
    pub id: AttemptId,
    /// The file, as read before the attempt.
    pub file: PluginFile,
    /// When the attempt started.
    pub started: Timestamp,
    /// Whether it runs with no other attempt running.
    pub alone: bool,
    /// How long it may take.
    pub limit: Duration,
}

/// What the child's result file held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChildResult {
    /// There is no file: the child wrote none (it crashed, hung or was cancelled first).
    Missing,
    /// The file holds a description of the plugin file.
    Described(Contents),
    /// The file holds the child's own report that the plugin file could not be described.
    Failed(DescribeError),
    /// The file exists and does not decode: written by another build, cut short or damaged.
    Unreadable(WireError),
}

/// What was seen of one attempt: the attempt and plain values read from files and from the OS.
///
/// [`outcome`](ProbeResult::outcome) turns it into a record. Nothing here is a decision: a test builds one with a
/// literal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeResult {
    /// The attempt.
    pub attempt: Attempt,
    /// What the child's result file held.
    pub child_result: ChildResult,
    /// The last phase the child recorded, or `None` when it recorded none.
    pub phase: Option<Phase>,
    /// How the process ended.
    pub exit: Exit,
}

/// Why a plugin file did not describe itself: the kind of failure and the cause's text.
///
/// The `Err` of a description (`Result<Contents, DescribeError>`); what a record records of it is the scanner's reading
/// ([`ProbeResult::outcome`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct DescribeError {
    /// How it failed.
    pub kind: FailureKind,
    /// The cause's text, cut at 1 KiB.
    pub message: Option<String>,
}

impl fmt::Display for DescribeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.message {
            Some(message) => write!(f, "{}: {message}", self.kind),
            None => self.kind.fmt(f),
        }
    }
}

impl Error for DescribeError {}

/// How far a child got, as it recorded itself. Later phases outrank earlier ones: a phase never goes back.
///
/// `Abandoned` and `Expired` outrank `Unloading`, so a child whose watcher ran while it unloaded is no longer
/// seen unloading. Of the unload notes only a hung unload survives that: an expired child that delivered its result
/// is noted as hung, an abandoned one is not noted at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Phase {
    /// Plugin code is about to run or running.
    Loading,
    /// The result is written and the module is unloading.
    Unloading,
    /// The child saw its parent vanish.
    Abandoned,
    /// The child's own backstop ran out.
    Expired,
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Phase::Loading => "loading",
            Phase::Unloading => "unloading",
            Phase::Abandoned => "abandoned",
            Phase::Expired => "expired",
        })
    }
}

/// How the process of an attempt ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Exit {
    /// It exited by itself.
    Exited(ExitStatus),
    /// The parent killed it at its time limit.
    KilledAtLimit,
    /// The parent gave up on it and ended it.
    Cancelled,
    /// Nobody watched it, or no process ran.
    Unknown,
}

/// How a process exited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitStatus {
    /// With this status code.
    Code(i32),
    /// By this signal.
    Signal(i32),
}

/// A result frame that cannot be read: our own infrastructure's failure, never the plugin's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WireError {
    /// Written by another build: a stale probe executable, or a sentinel left by an earlier build.
    BuildMismatch,
    /// Not a frame, or a payload that does not decode.
    Corrupt,
    /// A frame that ends before it should.
    Truncated,
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            WireError::BuildMismatch => "written by another build",
            WireError::Corrupt => "not a readable frame",
            WireError::Truncated => "a frame that ends too early",
        })
    }
}

impl Error for WireError {}
