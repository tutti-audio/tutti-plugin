use crate::{Exit, Pending};

/// What one child came to.
#[derive(Debug)]
#[must_use = "a Finished holds a Pending: commit it"]
pub(crate) struct Finished {
    /// The outcome, and the attempt's sentinel where the parent held it: commit it once the app has saved what it
    /// says. A child that is not given back yet leaves the sentinel for a later recovery, since it may still write
    /// its state.
    pub(crate) pending: Pending,
    /// How the process ended, for diagnostics. The outcome was decided from what the [`Evidence`](crate::Evidence)
    /// held. [`Exit::Unknown`] when no process ran.
    pub(crate) exit: Exit,
}
