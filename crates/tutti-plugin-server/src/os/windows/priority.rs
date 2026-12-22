//! Real-time priority on Windows. The `block_times` example includes this file too.

use thread_priority::{Error, ThreadPriority, set_current_thread_priority};

/// Gives the calling thread the highest priority of its process's class, `THREAD_PRIORITY_TIME_CRITICAL`.
pub(crate) fn realtime() -> Result<(), Error> {
    set_current_thread_priority(ThreadPriority::Max)
}
