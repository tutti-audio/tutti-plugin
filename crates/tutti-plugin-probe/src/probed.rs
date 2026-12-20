use tutti_plugin_scan::{Ended, Pending};

use crate::Reaper;

/// What one probe came to.
///
/// [`pending`](Probed::pending) is the result and its acknowledgement: commit it once the app has saved what it says
/// ([`Pending::commit`]); an `Err` outcome saves nothing, and committing it only deletes the attempt's files. A probe
/// that never ran a process has the nil attempt id (all zeros) when the attempt could not even be made.
#[derive(Debug)]
#[must_use = "a Probed holds a Pending: commit it"]
pub struct Probed {
    /// The outcome, and the attempt's sentinel where this probe held it. A child that is not given back yet leaves
    /// the sentinel for a later [`recover`](tutti_plugin_scan::recover): the child may still write its state.
    pub pending: Pending,
    /// How the process ended, for display. The outcome never reads it from here: it was decided from what the
    /// [`ProbeResult`](tutti_plugin_scan::ProbeResult) held. [`Ended::Unknown`] when no process ran.
    pub ended: Ended,
    /// Set when the OS has not given a killed child back yet.
    pub reaper: Option<Reaper>,
}
