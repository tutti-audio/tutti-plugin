use std::fmt;
use std::time::Duration;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::{AttemptId, Timestamp};

/// What happened in one attempt to open a plugin file.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Observation {
    /// The attempt.
    pub attempt: AttemptId,
    /// When it started.
    pub at: Timestamp,
    /// What went wrong.
    pub kind: FailureKind,
    /// Whether no other plugin was being opened at the same time.
    pub alone: bool,
}

/// Why a plugin file could not be opened.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Failure {
    /// What went wrong.
    pub kind: FailureKind,
    /// When it was first tried. This starts again when the file changes, and in most cases when it
    /// fails in another way.
    pub first: Timestamp,
    /// When it was last tried.
    pub last: Timestamp,
    /// How often it was tried since [`first`](Self::first).
    pub attempts: u32,
    /// What happened in the latest attempts, oldest first. Only a few are kept.
    pub observations: Vec<Observation>,
    /// A message for people, of at most 1 KiB.
    pub message: Option<String>,
}

/// What went wrong with a plugin file.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum FailureKind {
    /// The plugin crashed.
    Crashed(Crash),
    /// The plugin took too long.
    TimedOut {
        /// How long it was given.
        limit: Duration,
    },
    /// The process that had the plugin open was ended from outside.
    Interrupted(Interruption),
    /// The plugin said that it cannot start.
    Refused,
    /// The operating system does not allow the plugin to be loaded, for example because the user
    /// has not approved it on macOS. This is not the plugin's fault.
    SystemRefused,
    /// The file breaks the rules of its plugin format.
    Malformed(MalformedKind),
    /// The plugin is fine but cannot be used here, for example because it needs a newer version of
    /// CLAP.
    Incompatible,
    /// The operating system could not open the file.
    Io(IoKind),
}

/// How a plugin crashed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Crash {
    /// The operating system stopped it with this signal.
    Signal(i32),
    /// Its process ended with this exit code before it was done. The code can be 0.
    Exit(i32),
    /// It panicked.
    Panic,
}

/// How a process that had a plugin open was ended from outside.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Interruption {
    /// It got this signal, which users, other programs and the operating system send to stop a
    /// program.
    Signal(i32),
    /// It is not known, for example after a power failure or when your app crashed.
    Unknown,
}

/// How a file breaks the rules of its plugin format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum MalformedKind {
    /// It is not a plugin.
    NotAPlugin,
    /// The description of a plugin in it is not valid.
    Descriptor,
    /// Two plugins in it have the same id.
    DuplicateId,
    /// It holds no plugins.
    Empty,
    /// It has no version of the plugin for this operating system and processor.
    NoModule,
}

/// Why the operating system could not open a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum IoKind {
    /// The file does not exist.
    NotFound,
    /// Your user is not allowed to open it.
    PermissionDenied,
    /// Any other reason, such as a missing library that the plugin needs.
    Other,
}

/// Something that went wrong with a file whose plugins could still be listed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Note {
    /// A later attempt to open it crashed, took too long or was interrupted. It is not certain yet
    /// that the plugin is to blame.
    Suspect(Vec<Observation>),
    /// The plugin did not finish unloading.
    UnloadHung {
        /// The attempt in which this happened.
        attempt: AttemptId,
    },
    /// The plugin crashed while unloading.
    UnloadCrashed {
        /// The attempt in which this happened.
        attempt: AttemptId,
    },
    /// One of the plugins in the file could not be read and is not in the list.
    Skipped {
        /// Its position in the file: the index of the CLAP descriptor, or of the VST 3 class among
        /// all classes.
        index: u32,
        /// What went wrong.
        kind: FailureKind,
        /// A message for people.
        message: String,
    },
    /// Which older plugins the file's plugins [replace](crate::PluginRecord::replaces) could not be
    /// read.
    ///
    /// If `kind` is [`FailureKind::Interrupted`], the next scan asks again. Otherwise the file is
    /// not asked again until it changes.
    ReplacesUnread {
        /// What went wrong.
        kind: FailureKind,
        /// A message for people.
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
