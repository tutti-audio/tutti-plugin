use tutti_plugin_scan::{Exit, Pending};

use crate::ChildHandle;

/// What one probe came to.
///
/// [`pending`](ProbeOutput::pending) is the result and its acknowledgement: commit it once the app has saved what it says
/// ([`Pending::commit`]); an `Err` outcome saves nothing, and committing it only deletes the attempt's files. A probe
/// that never ran a process has the nil attempt id (all zeros) when the attempt could not even be made.
#[derive(Debug)]
#[must_use = "a ProbeOutput holds a Pending: commit it"]
pub struct ProbeOutput {
    /// The outcome, and the attempt's sentinel where this probe held it. A child that is not given back yet leaves
    /// the sentinel for a later [`recover`](tutti_plugin_scan::recover): the child may still write its state.
    pub pending: Pending,
    /// How the process ended, for display. The outcome never reads it from here: it was decided from what the
    /// [`ProbeResult`](tutti_plugin_scan::ProbeResult) held. [`Exit::Unknown`] when no process ran.
    pub exit: Exit,
    /// Set when the OS has not given a killed child back yet.
    pub child_handle: Option<ChildHandle>,
}
