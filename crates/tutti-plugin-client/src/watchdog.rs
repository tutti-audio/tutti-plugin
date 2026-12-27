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
/// A limit is counted for the oldest call of its kind without an answer, from when it was made or
/// from the last answer to an earlier call. A server does one call at a time, so a call made while
/// one of [the longer kind](Self::with_load) is unanswered waits behind it, and its own limit
/// counts from that answer. Deactivating is the exception: the server answers others meanwhile, so
/// theirs neither extend its limit nor wait for it.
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

    /// The limit of a call of `kind`.
    pub(crate) fn of(&self, kind: Kind) -> Option<Duration> {
        match kind {
            Kind::Quick => self.call,
            Kind::Busy | Kind::Deactivate => self.load,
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

/// How the server does a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Quick,
    /// May rightly take long, and calls made after it may wait behind it.
    Busy,
    /// May rightly take long, while the server answers others.
    Deactivate,
}

impl Kind {
    /// The kind of the call `name`.
    pub(crate) fn of(name: &str) -> Kind {
        match name {
            "deactivate" => Kind::Deactivate,
            "load" | "activate" | "abandon" | "close" | "save" | "restore" | "load_preset"
            | "select_port_config" | "open" => Kind::Busy,
            name if name.starts_with("ara") => Kind::Busy,
            _ => Kind::Quick,
        }
    }
}

/// Whether a call whose limit counts from `since` is past `limit`.
pub(crate) fn is_overdue(since: Instant, limit: Duration, now: Instant) -> bool {
    now.saturating_duration_since(since) >= limit
}
