use std::num::NonZeroU32;
use std::time::Duration;

use web_time::Instant;

/// How long a scan waits for a plugin, and how much a list of presets holds.
///
/// Start from the default and change what you need. Give the result to
/// [`Scanner::with_limits`](crate::Scanner::with_limits).
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use tutti_plugin_scan::Limits;
///
/// let limits = Limits {
///     timeout: Duration::from_secs(30),
///     ..Limits::default()
/// };
/// assert_eq!(limits.kill_timeout, Duration::from_secs(2));
/// assert_eq!(limits.alone_factor.get(), 2);
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// How long a plugin file may take before its process is killed. The default is 15 seconds.
    ///
    /// It also ends a search of the VST 3 preset folders, between two files.
    pub timeout: Duration,
    /// How many times longer a file may take when it is opened again by itself. The default is 2.
    ///
    /// A plugin that was too slow may only have been slowed down by the others.
    pub alone_factor: NonZeroU32,
    /// How long to wait for a process to end after it was killed. The default is 2 seconds.
    pub kill_timeout: Duration,
    /// How many files and folders [`Scanner::presets`](crate::Scanner::presets) looks at, the parts
    /// of a CLAP plugin that list presets among them. The default is 100 000.
    pub max_preset_files: usize,
    /// How many folders deep it searches below each folder of presets; 0 reads that folder's own
    /// files only. The default is 16.
    pub max_preset_depth: usize,
    /// How many presets it lists. The default is 50 000.
    pub max_presets: usize,
    /// How many bytes of text about presets it keeps: names, descriptions, paths and the like. The
    /// default is 16 MiB.
    pub max_preset_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            timeout: Duration::from_secs(15),
            alone_factor: NonZeroU32::new(2).unwrap(),
            kill_timeout: Duration::from_secs(2),
            max_preset_files: 100_000,
            max_preset_depth: 16,
            max_presets: 50_000,
            max_preset_bytes: 16 * 1024 * 1024,
        }
    }
}

impl Limits {
    /// Returns how long a file may take when it is opened by itself: [`timeout`](Self::timeout)
    /// times [`alone_factor`](Self::alone_factor).
    #[must_use]
    pub(crate) fn alone_timeout(&self) -> Duration {
        self.timeout.saturating_mul(self.alone_factor.get())
    }
}

/// Whether `limit` has passed between `started` and `now`: the one time rule, over instants a test
/// constructs.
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
            kill_timeout: Duration::ZERO,
            ..Limits::default()
        };
        assert_eq!(limits.alone_timeout(), Duration::from_secs(30));
    }

    #[test]
    fn the_default_limits_are_the_documented_ones() {
        let limits = Limits::default();
        assert_eq!(limits.timeout, Duration::from_secs(15));
        assert_eq!(limits.alone_factor.get(), 2);
        assert_eq!(limits.kill_timeout, Duration::from_secs(2));
        assert_eq!(limits.max_preset_files, 100_000);
        assert_eq!(limits.max_preset_depth, 16);
        assert_eq!(limits.max_presets, 50_000);
        assert_eq!(limits.max_preset_bytes, 16 << 20);
    }
}
