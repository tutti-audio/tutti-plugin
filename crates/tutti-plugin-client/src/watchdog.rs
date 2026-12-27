//! The limits past which a server counts as hanging.

use std::time::{Duration, Instant};

/// How long a server may take before it is killed as hanging. By default it is never killed.
///
/// A hanging server does not crash, so nothing else tells it from a slow one. Set the limits that
/// suit your app with [`Server::set_timeouts`](crate::Server::set_timeouts). A server past a limit
/// is killed, so that every [`Reply`](crate::Reply) fails and
/// [`Report::Ended`](crate::Report::Ended) comes, with
/// [`ExitCause::TimedOut`](crate::ExitCause::TimedOut).
///
/// A plugin may rightly take long: to load a large sample library, or while its license dialog
/// waits for your user. A server cannot tell that from a hang, so be generous.
///
/// A server does one call at a time, so a limit is counted for the oldest call without an answer,
/// from when it was made or from the last answer before it.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use tutti_plugin_client::Timeouts;
///
/// let timeouts = Timeouts::new()
///     .with_call(Duration::from_secs(10))
///     .with_load(Duration::from_secs(300))
///     .with_block(Duration::from_secs(5));
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Timeouts {
    pub(crate) call: Option<Duration>,
    pub(crate) load: Option<Duration>,
    pub(crate) block: Option<Duration>,
}

impl Timeouts {
    /// Returns limits under which a server is never killed.
    ///
    /// See [`Timeouts`]'s [examples](Timeouts#examples).
    #[must_use]
    pub const fn new() -> Timeouts {
        Timeouts {
            call: None,
            load: None,
            block: None,
        }
    }

    /// Returns these limits with `limit` for each call that is not [a load](Self::with_load).
    ///
    /// See [`Timeouts`]'s [examples](Timeouts#examples).
    #[must_use]
    pub const fn with_call(mut self, limit: Duration) -> Timeouts {
        self.call = Some(limit);
        self
    }

    /// Returns these limits with `limit` for the calls a plugin may rightly take long for: loading,
    /// activating, deactivating and closing it, saving and restoring its state, loading a preset,
    /// selecting a port layout, opening its editor and everything of ARA.
    ///
    /// See [`Timeouts`]'s [examples](Timeouts#examples).
    #[must_use]
    pub const fn with_load(mut self, limit: Duration) -> Timeouts {
        self.load = Some(limit);
        self
    }

    /// Returns these limits with `limit` for one block: how long a plugin's audio thread may stay
    /// in one. Leave room for blocks rendered offline, which may take far longer than they last.
    ///
    /// The server is asked while it is idle, so a block that hangs while a call runs is found
    /// after the call.
    ///
    /// See [`Timeouts`]'s [examples](Timeouts#examples).
    #[must_use]
    pub const fn with_block(mut self, limit: Duration) -> Timeouts {
        self.block = Some(limit);
        self
    }

    /// The limit of the call `name`.
    pub(crate) fn of_call(&self, name: &str) -> Option<Duration> {
        match name {
            "load" | "activate" | "deactivate" | "abandon" | "close" | "save" | "restore"
            | "load_preset" | "select_port_config" | "open" => self.load,
            name if name.starts_with("ara") => self.load,
            _ => self.call,
        }
    }

    /// How often to look, if there is anything to look for.
    pub(crate) fn tick(&self) -> Option<Duration> {
        let least = [self.call, self.load, self.block]
            .into_iter()
            .flatten()
            .min()?;
        Some((least / 4).clamp(Duration::from_millis(10), Duration::from_secs(1)))
    }
}

/// When the call made at `sent` is past `limit`, with the last answer at `answered`.
pub(crate) fn is_overdue(sent: Instant, answered: Instant, limit: Duration, now: Instant) -> bool {
    now.saturating_duration_since(sent.max(answered)) >= limit
}
