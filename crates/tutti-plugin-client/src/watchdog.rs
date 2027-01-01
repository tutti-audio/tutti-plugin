//! The limits past which a server counts as hanging.

use std::time::{Duration, Instant};

use tutti_plugin_wire::Ask;

/// How long a server may take before it is killed as hanging.
///
/// A hanging server does not crash, so nothing else tells it from a slow one. These are the limits
/// a server has unless you say otherwise:
///
/// - 30 seconds [from its start until it is ready](Self::with_spawn). No code of a plugin runs in
///   that time, so a program that takes longer is no server, or hangs.
/// - 300 seconds for [a call a plugin may rightly take long for](Self::with_load), such as a load.
/// - 30 seconds for [any other call](Self::with_call).
/// - 10 seconds for [one block](Self::with_block) of a plugin's audio.
///
/// Set the limits that suit your app when you [start the server](crate::Server::spawn), or later
/// with [`Server::set_timeouts`](crate::Server::set_timeouts). A server past a limit is killed, so
/// that every [`Reply`](crate::Reply) fails and [`Report::Ended`](crate::Report::Ended) comes,
/// with [`ExitCause::TimedOut`](crate::ExitCause::TimedOut).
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
/// # A plugin's menu items
///
/// [`run_menu_item`](crate::Plugin::run_menu_item) has no limit. Its reply comes when the plugin
/// is done with the item, which for one that opens a dialog is when your user closes it, and
/// killing the server then would lose their work. Until that reply comes, no call made after it is
/// counted, and neither is a deactivation made before it.
///
/// So no limit finds a menu item that hangs. [`Server::kill`](crate::Server::kill) ends it.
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

/// The limits a server has unless said otherwise.
const SPAWN_LIMIT: Duration = Duration::from_secs(30);
const LOAD_LIMIT: Duration = Duration::from_secs(300);
const CALL_LIMIT: Duration = Duration::from_secs(30);
const BLOCK_LIMIT: Duration = Duration::from_secs(10);

impl Default for Timeouts {
    fn default() -> Timeouts {
        Timeouts::new()
    }
}

impl Timeouts {
    /// Returns the limits a server has unless you say otherwise: 30 seconds to be
    /// [ready](Self::with_spawn), 300 seconds for [a load](Self::with_load), 30 seconds for
    /// [another call](Self::with_call) and 10 seconds for [a block](Self::with_block).
    ///
    /// See [`Timeouts`]'s [examples](Timeouts#examples).
    #[must_use]
    pub const fn new() -> Timeouts {
        Timeouts {
            call: Some(CALL_LIMIT),
            load: Some(LOAD_LIMIT),
            block: Some(BLOCK_LIMIT),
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

    /// Returns these limits with `limit` for each call that is not [a long one](Self::with_load),
    /// in place of 30 seconds. A plugin's [menu item](Timeouts#a-plugins-menu-items) has no limit.
    ///
    /// See [`Timeouts`]'s [examples](Timeouts#examples).
    #[must_use]
    pub const fn with_call(mut self, limit: Duration) -> Timeouts {
        self.call = Some(limit);
        self
    }

    /// Returns these limits with `limit` for the calls a plugin may rightly take long for, in
    /// place of 300 seconds: loading, activating, deactivating and closing it, saving and
    /// restoring its state, loading a preset, selecting a port layout, opening and closing its
    /// editor and everything of ARA.
    ///
    /// See [`Timeouts`]'s [examples](Timeouts#examples).
    #[must_use]
    pub const fn with_load(mut self, limit: Duration) -> Timeouts {
        self.load = Some(limit);
        self
    }

    /// Returns these limits with `limit` for one block, in place of 10 seconds: how long a
    /// plugin's audio thread may stay in one. Leave room for blocks rendered offline, which may
    /// take far longer than they last. What an offline block waits, before the plugin runs it, for
    /// a value set before it is not part of this.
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

    /// Returns these limits with none for a call that is not [a long one](Self::with_load). A
    /// call that hangs then keeps its reply, and those of the calls behind it, waiting until you
    /// [kill the server](crate::Server::kill).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_client::Timeouts;
    ///
    /// // A server that is run under a debugger, where a call may stop at a breakpoint.
    /// let timeouts = Timeouts::new()
    ///     .without_spawn()
    ///     .without_load()
    ///     .without_call()
    ///     .without_block();
    /// ```
    #[must_use]
    pub const fn without_call(mut self) -> Timeouts {
        self.call = None;
        self
    }

    /// Returns these limits with none for [the calls](Self::with_load) a plugin may rightly take
    /// long for.
    ///
    /// See the example of [`without_call`](Self::without_call).
    #[must_use]
    pub const fn without_load(mut self) -> Timeouts {
        self.load = None;
        self
    }

    /// Returns these limits with none for one block, for example to render offline with a plugin
    /// that may take any time for one.
    ///
    /// See the example of [`without_call`](Self::without_call).
    #[must_use]
    pub const fn without_block(mut self) -> Timeouts {
        self.block = None;
        self
    }

    /// The limit of a call of `kind`.
    pub(crate) fn limit_for(&self, kind: CallKind) -> Option<Duration> {
        match kind {
            CallKind::Quick => self.call,
            CallKind::Busy | CallKind::Deactivate => self.load,
            CallKind::Menu => None,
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
    /// A menu's item, which may wait for the app's user for any time, and calls made after it may
    /// wait behind it.
    Menu,
}

impl From<&Ask<'_>> for CallKind {
    fn from(ask: &Ask<'_>) -> CallKind {
        match ask {
            Ask::RunMenuItem(_) => CallKind::Menu,
            Ask::Deactivate { .. } => CallKind::Deactivate,
            Ask::Load { .. }
            | Ask::Activate { .. }
            | Ask::Abandon
            | Ask::Close
            // The server leaves it until no plugin code is on the stack, as it may end an editor.
            | Ask::CloseEditor
            | Ask::Save(_)
            | Ask::Restore(..)
            | Ask::LoadPreset { .. }
            | Ask::SelectPortConfig(_)
            | Ask::OpenEditor { .. }
            | Ask::OpenEditorIn { .. }
            | Ask::Ara(_) => CallKind::Busy,
            Ask::SetWorkgroup(_)
            | Ask::Ports
            | Ask::Params
            | Ask::SetBypass(_)
            | Ask::IsBypassed
            | Ask::SetTrack(_)
            | Ask::PortConfigs
            | Ask::CurrentPortConfig
            | Ask::NoteNames
            | Ask::CompatibleParam { .. }
            | Ask::Programs
            | Ask::ControlPages
            | Ask::ShowAutomation { .. }
            | Ask::ShowMapping { .. }
            | Ask::MenuItems { .. }
            | Ask::SetValues { .. }
            | Ask::ReadValues
            | Ask::Blocked
            | Ask::Value { .. }
            | Ask::ValueToText { .. }
            | Ask::TextToValue { .. }
            | Ask::ToPlain { .. }
            | Ask::ToNormalized { .. }
            | Ask::EditorSize
            | Ask::EditorCanResize
            | Ask::EditorAdjustSize { .. }
            | Ask::EditorSetSize { .. }
            | Ask::EditorSetScale { .. } => CallKind::Quick,
        }
    }
}

/// Whether a call whose limit counts from `since` is past `limit`.
pub(crate) fn is_past_limit(since: Instant, limit: Duration, now: Instant) -> bool {
    now.saturating_duration_since(since) >= limit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_limit_has_a_default() {
        let limits = Timeouts::new();
        assert_eq!(limits.spawn, Some(Duration::from_secs(30)));
        assert_eq!(limits.load, Some(Duration::from_secs(300)));
        assert_eq!(limits.call, Some(Duration::from_secs(30)));
        assert_eq!(limits.block, Some(Duration::from_secs(10)));
        assert_eq!(Timeouts::default(), limits);
    }

    #[test]
    fn each_limit_can_be_left_out_alone() {
        let all = Timeouts::new();
        let expected = |spawn, load, call, block| Timeouts {
            spawn,
            load,
            call,
            block,
        };
        let (spawn, load, call, block) = (all.spawn, all.load, all.call, all.block);
        assert_eq!(all.without_spawn(), expected(None, load, call, block));
        assert_eq!(all.without_load(), expected(spawn, None, call, block));
        assert_eq!(all.without_call(), expected(spawn, load, None, block));
        assert_eq!(all.without_block(), expected(spawn, load, call, None));
    }
}
