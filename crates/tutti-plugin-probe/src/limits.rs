use std::num::NonZeroU32;
use std::time::Duration;

use tutti_plugin_db::Lane;
use web_time::Instant;

/// How long a probe may take, and how long a killed one may take to be given back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// How long an attempt in the [`Shared`](Lane::Shared) lane may run before it is killed. Default 15 s.
    pub timeout: Duration,
    /// The factor an attempt in the [`Alone`](Lane::Alone) lane has more room by: a plugin that was too slow among
    /// others gets this much more to show it is not. At least 1, so no attempt alone gets no time. Default 2.
    pub alone_factor: NonZeroU32,
    /// How long the OS has, after a kill, to give the child back before it is handed over as a [`Reaper`](crate::Reaper).
    /// Default 2 s.
    pub reap: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            timeout: Duration::from_secs(15),
            alone_factor: NonZeroU32::new(2).unwrap(),
            reap: Duration::from_secs(2),
        }
    }
}

impl Limits {
    /// How long an attempt in `lane` may run: `timeout`, and for an attempt alone `timeout × alone_factor`.
    #[must_use]
    pub fn limit_for(&self, lane: Lane) -> Duration {
        match lane {
            Lane::Alone => self.timeout.saturating_mul(self.alone_factor.get()),
            _ => self.timeout,
        }
    }
}

/// Whether `limit` has passed between `started` and `now`: the one time rule, over instants a test constructs.
pub(crate) fn limit_reached(started: Instant, now: Instant, limit: Duration) -> bool {
    now.saturating_duration_since(started) >= limit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_is_reached_at_the_limit_and_not_before() {
        let started = Instant::now();
        let limit = Duration::from_secs(15);
        assert!(limit_reached(started, started + limit, limit));
        assert!(!limit_reached(
            started,
            started + limit - Duration::from_nanos(1),
            limit
        ));
        assert!(limit_reached(
            started,
            started + limit + Duration::from_secs(1),
            limit
        ));
    }

    #[test]
    fn a_now_before_the_start_is_not_the_limit() {
        let now = Instant::now();
        let started = now + Duration::from_secs(1);
        assert!(!limit_reached(started, now, Duration::from_secs(1)));
        assert!(limit_reached(started, now, Duration::ZERO));
    }

    #[test]
    fn an_attempt_alone_has_more_room() {
        let limits = Limits {
            timeout: Duration::from_secs(10),
            alone_factor: NonZeroU32::new(3).unwrap(),
            reap: Duration::ZERO,
        };
        assert_eq!(limits.limit_for(Lane::Shared), Duration::from_secs(10));
        assert_eq!(limits.limit_for(Lane::Alone), Duration::from_secs(30));
    }

    #[test]
    fn the_default_limits_are_the_documented_ones() {
        let limits = Limits::default();
        assert_eq!(limits.timeout, Duration::from_secs(15));
        assert_eq!(limits.alone_factor.get(), 2);
        assert_eq!(limits.reap, Duration::from_secs(2));
    }
}
