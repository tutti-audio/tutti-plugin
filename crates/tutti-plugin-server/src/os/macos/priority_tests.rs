use std::thread;

use mach2::thread_policy::thread_policy_get;

use super::*;

/// Apple silicon's tick of 125/3 ns.
const APPLE_SILICON: mach_timebase_info_data_t = mach_timebase_info_data_t {
    numer: 125,
    denom: 3,
};

fn fields(policy: thread_time_constraint_policy) -> [u32; 3] {
    [policy.period, policy.computation, policy.constraint]
}

#[test]
fn a_thread_may_take_its_period_and_is_expected_to_work_for_half_of_it() {
    // 512 frames at 48 kHz: 32/3 ms, at 24 ticks to the microsecond.
    let period = Duration::from_secs_f64(512.0 / 48_000.0);
    let asked = fields(constraint(period, APPLE_SILICON));
    for (ticks, expected) in asked.into_iter().zip([256_000u32, 128_000, 256_000]) {
        assert!(ticks.abs_diff(expected) <= 1, "{ticks} for {expected}");
    }
}

/// One frame, and no audio device's block: the system takes both.
#[test]
fn every_period_is_granted() {
    for period in [Duration::from_micros(21), Duration::from_secs(20)] {
        thread::spawn(move || realtime(period).map(drop))
            .join()
            .expect("no panic")
            .expect("granted");
    }
}

/// What the system has of the thread afterwards is what was asked, and no default.
#[test]
fn the_thread_has_the_constraint() {
    thread::spawn(|| {
        let period = Duration::from_millis(5);
        realtime(period).expect("granted");
        let mut ticks = mach_timebase_info_data_t { numer: 0, denom: 0 };
        // SAFETY: a live local to write to.
        unsafe { mach_timebase_info(&mut ticks) };
        let mut has = thread_time_constraint_policy {
            period: 0,
            computation: 0,
            constraint: 0,
            preemptible: 0,
        };
        let mut count = THREAD_TIME_CONSTRAINT_POLICY_COUNT;
        let mut is_default = 0;
        // SAFETY: the calling thread's own port, and live locals of the lengths the call is told.
        let result = unsafe {
            thread_policy_get(
                libc::pthread_mach_thread_np(libc::pthread_self()),
                THREAD_TIME_CONSTRAINT_POLICY,
                (&raw mut has).cast(),
                &mut count,
                &mut is_default,
            )
        };
        assert_eq!((result, is_default), (KERN_SUCCESS, 0));
        assert_eq!(fields(has), fields(constraint(period, ticks)));
    })
    .join()
    .expect("the thread has it");
}
