//! What a scan decides: which files to open, what an attempt's evidence means for a record, whose fault a crash is
//! and when to try again.
//!
//! Everything here is a pure function over values. Nothing in this module starts a process or a thread, reads a clock
//! or touches the file system, so a test builds the inputs and calls it. Keep it so: what reads the world is in the
//! crate's other modules, and hands these rules what it saw.

mod evidence;
mod outcome;
mod policy;
mod scan_job;

pub(crate) use evidence::{
    Attempt, ChildResult, DescribeError, Evidence, Exit, ExitStatus, FrameError, Phase, Task,
};
pub(crate) use outcome::{NotRecorded, Outcome, Verdict};
pub(crate) use policy::{Policy, Retries, SCANNER_VERSION};
#[cfg(test)]
pub(crate) use scan_job::Reason;
pub(crate) use scan_job::{ScanJob, scan_jobs};
