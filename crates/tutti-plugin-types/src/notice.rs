use bitflags::bitflags;
use tutti_units::Tail;

bitflags! {
    /// Why a plugin asks to be restarted.
    ///
    /// Empty means the plugin gave no reason: CLAP `request_restart` alone, VST 3 `kPrefetchableSupportChanged`.
    ///
    /// With the `serde` feature the serde form is bitflags' own: flag names joined by ` | ` in a human-readable format, the bits as a `u8` in a binary one.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    pub struct RestartReasons: u8 {
        /// VST 3 `kReloadComponent`: the plugin is to be closed and loaded again. A deactivate and an activate do not
        /// satisfy it.
        const RELOAD = 1 << 0;
        /// The ports changed: deactivate, make a setup from the plugin's ports read again, and activate.
        const PORTS = 1 << 1;
        /// The latency changed: deactivate and activate, and read the new latency from the activation.
        const LATENCY = 1 << 2;
    }
}

/// Something a plugin told its host, for the app to act on.
///
/// A notice is a level, not a count: a plugin that says a thing twice before the app takes its notices says it once.
///
/// ```
/// use tutti_plugin_types::{Notice, RestartReasons};
///
/// fn needs_reload(notices: &[Notice]) -> bool {
///     notices
///         .iter()
///         .any(|n| matches!(n, Notice::Restart(why) if why.contains(RestartReasons::RELOAD)))
/// }
/// assert!(!needs_reload(&[Notice::StateDirty]));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Notice {
    /// The plugin asks for a restart: deactivate and activate it, or, with [`RestartReasons::RELOAD`], close it and
    /// load it again.
    Restart(RestartReasons),
    /// Parameters changed on the plugin's side.
    ParamsChanged {
        /// The values changed (a preset was loaded, say): read each value the app shows again.
        values: bool,
        /// The names, flags, ids or texts changed, or everything about them: list the parameters again, and read their
        /// values.
        info: bool,
    },
    /// Ports were renamed and nothing else about them changed: read the ports again for their names.
    PortsRenamed,
    /// The plugin's tail is now this long. An activation still holds the tail read when it was made.
    TailChanged(Tail),
    /// The plugin's state differs from what was last saved: mark the project modified, or save the state again.
    StateDirty,
    /// A sleeping plugin wants to be processed: a host that stops calling one starts again.
    ProcessRequested,
}
