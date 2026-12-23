//! Real-time priority on unix. The `block_times` example includes this file too.

use thread_priority::unix::{
    RealtimeThreadSchedulePolicy, ThreadSchedulePolicy, set_thread_priority_and_policy,
    thread_native_id,
};
use thread_priority::{Error, ThreadPriority, ThreadPriorityValue};

/// Where the thread stands among the real-time ones, of thread-priority's 0 to 99: high, and below the top, which
/// audio systems keep for their drivers.
const PRIORITY: u8 = 70;

/// The calling thread's real-time priority, which ends with the thread.
pub(crate) struct Realtime;

/// Gives the calling thread real-time priority. On Linux this takes an `rtprio` limit or `CAP_SYS_NICE`.
pub(crate) fn realtime() -> Result<Realtime, Error> {
    let priority = ThreadPriorityValue::try_from(PRIORITY)
        .map_err(|_| Error::Priority("the priority is out of range"))?;
    set_thread_priority_and_policy(
        thread_native_id(),
        ThreadPriority::Crossplatform(priority),
        ThreadSchedulePolicy::Realtime(RealtimeThreadSchedulePolicy::Fifo),
    )?;
    Ok(Realtime)
}
