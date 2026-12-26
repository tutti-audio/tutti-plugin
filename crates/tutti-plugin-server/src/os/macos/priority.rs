//! Real-time scheduling on macOS. The `block_times` example includes this file too.

use std::io;
use std::time::Duration;

use mach2::kern_return::KERN_SUCCESS;
use mach2::mach_time::{mach_timebase_info, mach_timebase_info_data_t};
use mach2::thread_policy::{
    THREAD_TIME_CONSTRAINT_POLICY, THREAD_TIME_CONSTRAINT_POLICY_COUNT, thread_policy_set,
    thread_time_constraint_policy,
};

/// The least and the most computation the system takes: an ask outside them is refused.
const MIN_COMPUTATION: Duration = Duration::from_micros(50);
const MAX_COMPUTATION: Duration = Duration::from_millis(50);
/// The longest period asked for. A longer one tells the system nothing more, and must fit its 32
/// bits.
const MAX_PERIOD: Duration = Duration::from_secs(1);

/// The calling thread's real-time scheduling, which ends with the thread.
pub(crate) struct Realtime;

/// Has the calling thread scheduled as one that works once in each `period` and must be done by its
/// end. This is what macOS wants of audio threads: their own thread of Core Audio's has such a
/// constraint, and a thread needs one to join an audio workgroup.
pub(crate) fn realtime(period: Duration) -> io::Result<Realtime> {
    let mut ticks = mach_timebase_info_data_t { numer: 0, denom: 0 };
    // SAFETY: a live local to write to.
    let result = unsafe { mach_timebase_info(&mut ticks) };
    if result != KERN_SUCCESS || ticks.numer == 0 {
        return Err(refused("mach_timebase_info", result));
    }
    let mut constraint = constraint(period, ticks);
    // SAFETY: the calling thread's own port, and the policy with its own length, which the call reads and keeps no
    // pointer to.
    let result = unsafe {
        thread_policy_set(
            libc::pthread_mach_thread_np(libc::pthread_self()),
            THREAD_TIME_CONSTRAINT_POLICY,
            (&raw mut constraint).cast(),
            THREAD_TIME_CONSTRAINT_POLICY_COUNT,
        )
    };
    if result != KERN_SUCCESS {
        return Err(refused("thread_policy_set", result));
    }
    Ok(Realtime)
}

/// The constraint of a thread that may take all of `period` and is expected to work for half of it,
/// as Core Audio's own thread asks since macOS 12. `ticks` is the length of the system's tick, in
/// nanoseconds.
fn constraint(period: Duration, ticks: mach_timebase_info_data_t) -> thread_time_constraint_policy {
    let period = period.clamp(2 * MIN_COMPUTATION, MAX_PERIOD);
    let computation = (period / 2).min(MAX_COMPUTATION);
    let in_ticks = |time: Duration| {
        let ticks = time.as_nanos() * u128::from(ticks.denom) / u128::from(ticks.numer);
        u32::try_from(ticks).unwrap_or(u32::MAX)
    };
    thread_time_constraint_policy {
        period: in_ticks(period),
        computation: in_ticks(computation),
        constraint: in_ticks(period),
        preemptible: 1,
    }
}

fn refused(call: &str, result: i32) -> io::Error {
    io::Error::other(format!("{call} answered {result}"))
}

#[cfg(test)]
#[path = "priority_tests.rs"]
mod tests;
