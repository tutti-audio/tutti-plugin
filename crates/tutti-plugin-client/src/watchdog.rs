//! The limits past which a server counts as hanging.

use std::time::{Duration, Instant};

/// How long a server may take before it is killed as hanging.
///
/// By default one limit is set: 30 seconds from the start of the server until it is ready. No code
/// of a plugin runs in that time, so a program that takes longer is no server, or hangs. A server
/// that is ready is by default never killed.
///
/// A hanging server does not crash, so nothing else tells it from a slow one. Set the limits that
/// suit your app when you [start the server](crate::Server::spawn), or later with
/// [`Server::set_timeouts`](crate::Server::set_timeouts). A server past a limit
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
///     .with_spawn(Duration::from_secs(10))
///     .with_call(Duration::from_secs(10))
///     .with_load(Duration::from_secs(300))
///     .with_block(Duration::from_secs(5));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    pub(crate) call: Option<Duration>,
    pub(crate) load: Option<Duration>,
    pub(crate) block: Option<Duration>,
    pub(crate) spawn: Option<Duration>,
}

/// How long a server may take to be ready, unless said otherwise.
const SPAWN_LIMIT: Duration = Duration::from_secs(30);

impl Default for Timeouts {
    fn default() -> Timeouts {
        Timeouts::new()
    }
}

impl Timeouts {
    /// Returns the limits a server has unless you say otherwise: 30 seconds to be
    /// [ready](Self::with_spawn), and none after that.
    ///
    /// See [`Timeouts`]'s [examples](Timeouts#examples).
    #[must_use]
    pub const fn new() -> Timeouts {
        Timeouts {
            call: None,
            load: None,
            block: None,
            spawn: Some(SPAWN_LIMIT),
        }
    }

    /// Returns these limits with `limit` for how long a server may take from its start until it is
    /// ready, in place of 30 seconds. It counts only for [`Server::spawn`](crate::Server::spawn),
    /// which you give them to.
    ///
    /// See [`Timeouts`]'s [examples](Timeouts#examples).
    #[must_use]
    pub const fn with_spawn(mut self, limit: Duration) -> Timeouts {
        self.spawn = Some(limit);
        self
    }

    /// Returns these limits with none for how long a server may take to be ready.
    ///
    /// A program that runs and is no server is then waited for until you drop the reply of
    /// [`Server::spawn`](crate::Server::spawn).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_client::Timeouts;
    ///
    /// // A server that is run under a debugger.
    /// let timeouts = Timeouts::new().without_spawn();
    /// ```
    #[must_use]
    pub const fn without_spawn(mut self) -> Timeouts {
        self.spawn = None;
        self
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
    pub(crate) fn limit_for(&self, kind: CallKind) -> Option<Duration> {
        match kind {
            CallKind::Quick => self.call,
            CallKind::Busy | CallKind::Deactivate => self.load,
        }
    }

    /// How often to check the limits, if there is one.
    pub(crate) fn check_interval(&self, is_awaiting_first_message: bool) -> Option<Duration> {
        let spawn = self.spawn.filter(|_| is_awaiting_first_message);
        let shortest_limit = [self.call, self.load, self.block, spawn]
            .into_iter()
            .flatten()
            .min()?;
        Some((shortest_limit / 4).clamp(Duration::from_millis(10), Duration::from_secs(1)))
    }
}

/// How the server does a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallKind {
    Quick,
    /// May rightly take long, and calls made after it may wait behind it.
    Busy,
    /// May rightly take long, while the server answers others.
    Deactivate,
}

impl CallKind {
    /// The kind of the call `name`.
    pub(crate) fn of_call(name: &str) -> CallKind {
        match name {
            "deactivate" => CallKind::Deactivate,
            "load" | "activate" | "abandon" | "close" | "save" | "restore" | "load_preset"
            | "select_port_config" | "open" => CallKind::Busy,
            name if name.starts_with("ara") => CallKind::Busy,
            _ => CallKind::Quick,
        }
    }
}

/// Whether a call whose limit counts from `since` is past `limit`.
pub(crate) fn is_past_limit(since: Instant, limit: Duration, now: Instant) -> bool {
    now.saturating_duration_since(since) >= limit
}
