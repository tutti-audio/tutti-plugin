//! What a plugin says, as one stream, in this process or in a server.

use std::process::ExitStatus;

use tutti_units::{Losses, Normalized};

use crate::{Error, Notice, ParamId};

/// A place in the order of what you give a plugin and what it says. A later one is greater.
///
/// The control side of an active plugin returns one from `set_all`, which gives values, and from
/// `read_values`, which asks for them. Marks of two plugins say nothing of each other.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{Report, ValueMark};
///
/// /// Whether `report` says the plugin has what was given at `given`.
/// fn has_arrived(report: &Report, given: ValueMark) -> bool {
///     matches!(report, Report::ValuesTaken(mark) if *mark >= given)
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ValueMark(u64);

impl ValueMark {
    /// For a plugin host, which draws the marks.
    #[doc(hidden)]
    #[must_use]
    pub const fn new(place: u64) -> ValueMark {
        ValueMark(place)
    }

    /// For a plugin host, which sends a mark from one process to another.
    #[doc(hidden)]
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// One thing a plugin says, in the order it said it.
///
/// A plugin in a server gives them through its `Reports`; a plugin in your own process through
/// `Controller::try_next_report`.
///
/// Two readings that failed are equal if they failed with the same [kind](Error::kind) and message.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Report {
    /// What the plugin reports.
    Notice(Notice),
    /// The answer to `read_values`.
    ///
    /// Of several you have not taken, a reading with values replaces all before it. One that failed
    /// replaces only others that failed. So a reading you asked for may be reported as a later one:
    /// wait for `at >= asked`, not for `at == asked`.
    ///
    /// None comes after [`Ended`](Self::Ended), nor after the plugin was dropped or closed.
    ValuesRead {
        /// What `read_values` returned for this reading.
        at: ValueMark,
        /// Each parameter that could be read and its value, with those still on their way to the
        /// plugin in their place. Or why the values were not read, which is
        /// [`ErrorKind::Gone`](crate::ErrorKind::Gone) if a server ended first.
        values: Result<Vec<(ParamId, Normalized)>, Error>,
    },
    /// The plugin has every value given up to this mark, but those a restore asked for since has
    /// dropped. What it reported before it had them came before this.
    ValuesTaken(ValueMark),
    /// So many reports did not fit and were dropped. Only gestures, groups of edits and requests to
    /// clear a parameter are ever dropped: take a gesture you saw begin as ended, and read the
    /// values again.
    Lost(Losses),
    /// The server ended. Nothing follows. A plugin in your own process never says this.
    Ended(Exit),
}

impl PartialEq for Report {
    fn eq(&self, other: &Report) -> bool {
        match (self, other) {
            (Report::Notice(a), Report::Notice(b)) => a == b,
            (
                Report::ValuesRead { at, values },
                Report::ValuesRead {
                    at: other_at,
                    values: other_values,
                },
            ) => {
                let is_same = match (values, other_values) {
                    (Ok(a), Ok(b)) => a == b,
                    (Err(a), Err(b)) => a.kind() == b.kind() && a.reason() == b.reason(),
                    _ => false,
                };
                at == other_at && is_same
            }
            (Report::ValuesTaken(a), Report::ValuesTaken(b)) => a == b,
            (Report::Lost(a), Report::Lost(b)) => a == b,
            (Report::Ended(a), Report::Ended(b)) => a == b,
            // Each variant by name, so that a new one does not compile until it equals itself.
            (
                Report::Notice(_)
                | Report::ValuesRead { .. }
                | Report::ValuesTaken(_)
                | Report::Lost(_)
                | Report::Ended(_),
                _,
            ) => false,
        }
    }
}

/// How a plugin server ended.
///
/// A connection to a server in the app's own process ends at once, without a process to wait for,
/// and so has no [`status`](Exit::status).
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{Exit, ExitCause};
///
/// fn report(exit: Exit) {
///     match exit.cause() {
///         ExitCause::TimedOut => println!("a plugin hung"),
///         ExitCause::Killed => println!("you killed the server"),
///         _ => println!("the server ended: {:?}", exit.status()),
///     }
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exit {
    status: Option<ExitStatus>,
    cause: ExitCause,
}

impl Exit {
    /// For the plugin client, which saw the process end.
    #[doc(hidden)]
    #[must_use]
    pub const fn new(status: Option<ExitStatus>, cause: ExitCause) -> Exit {
        Exit { status, cause }
    }

    /// Returns the status of the process, or `None` if the system did not give one.
    ///
    /// See [`Exit`]'s [examples](Exit#examples).
    #[must_use]
    pub fn status(&self) -> Option<ExitStatus> {
        self.status
    }

    /// Returns why the process ended.
    ///
    /// See [`Exit`]'s [examples](Exit#examples).
    #[must_use]
    pub fn cause(&self) -> ExitCause {
        self.cause
    }
}

/// Why a server ended.
///
/// See [`Exit`]'s [examples](Exit#examples).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExitCause {
    /// It ended by itself, as when a plugin crashes it.
    Exited,
    /// You killed it.
    Killed,
    /// It was killed for passing one of its time limits.
    TimedOut,
}
