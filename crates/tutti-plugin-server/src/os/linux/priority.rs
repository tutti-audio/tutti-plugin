//! Real-time priority on Linux. The `block_times` example includes this file too.

use std::time::Duration;

use thread_priority::unix::{
    RealtimeThreadSchedulePolicy, ThreadSchedulePolicy, set_thread_priority_and_policy,
    thread_native_id,
};
use thread_priority::{Error, ThreadPriority, ThreadPriorityValue};

/// Where the thread stands among the real-time ones, of thread-priority's 0 to 99: high, and below the top, which
/// audio systems keep for their drivers.
const PRIORITY: u8 = 70;

// What is asked once the system has refused: `ask`, whose `Error` says why the thread has no priority.
#[cfg_attr(
    all(target_os = "linux", feature = "rtkit"),
    path = "priority/rtkit.rs"
)]
#[cfg_attr(
    not(all(target_os = "linux", feature = "rtkit")),
    path = "priority/no_rtkit.rs"
)]
mod fallback;

/// The calling thread's real-time priority, which ends with the thread.
pub(crate) struct Realtime;

/// Gives the calling thread real-time priority: it takes an `rtprio` limit or `CAP_SYS_NICE`, or, with the `rtkit`
/// feature, the RealtimeKit service. The system asks no period of it.
pub(crate) fn realtime(_period: Duration) -> Result<Realtime, fallback::Error> {
    system()
        .or_else(|refused| fallback::ask(refused, PRIORITY))
        .map(|()| Realtime)
}

/// Asks the system itself.
fn system() -> Result<(), Error> {
    let priority = ThreadPriorityValue::try_from(PRIORITY)
        .map_err(|_| Error::Priority("the priority is out of range"))?;
    set_thread_priority_and_policy(
        thread_native_id(),
        ThreadPriority::Crossplatform(priority),
        ThreadSchedulePolicy::Realtime(RealtimeThreadSchedulePolicy::Fifo),
    )
}
