use bitflags::bitflags;
use tutti_param::ParamId;
use tutti_units::{Normalized, Tail};

use crate::EditorSize;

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

/// What a plugin's user did to one parameter in the plugin's own window.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum EditKind {
    /// A gesture started (a knob was grabbed): begin an automation touch.
    Begin,
    /// The parameter was set to this value: record it. It may stand with no [`Begin`](Self::Begin), from a plugin that
    /// edits without a gesture.
    Value(Normalized),
    /// The gesture ended: end the automation touch.
    End,
}

// A `Normalized` is never NaN, so equality is reflexive.
impl Eq for EditKind {}

/// Something a plugin told its host, for the app to act on.
///
/// The edit notices ([`Edit`](Self::Edit), [`EditGroupBegin`](Self::EditGroupBegin),
/// [`EditGroupEnd`](Self::EditGroupEnd)) are a sequence, in their order. Every other notice is a level, not a count: a
/// plugin that says such a thing twice before the app takes its notices says it once.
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
    /// The plugin has parameter values or edits to write and asks to be given the chance: run a block, or, when the
    /// app runs none, call the processor's `flush`. CLAP `params.request_flush`.
    FlushRequested,
    /// The plugin asks for its editor to be opened.
    EditorRequested,
    /// The plugin asked, from a thread that is not the main one, for its editor to have this size; the last ask wins.
    /// The app resizes its window and gives the editor the size (`set_size`). `tutti-plugin-client` also gives it for
    /// every ask of an editor inside a window of the app's, which its server answers no.
    EditorResize(EditorSize),
    /// The plugin says its window was closed or its connection to it lost (CLAP `gui.closed`). Where the plugin says
    /// the editor was destroyed the host has ended it, and it is not open (but for a take inside its
    /// `keeping_editors`, which leaves it to the close); otherwise it is, and the app closes it.
    EditorClosed,
    /// The plugin registered or unregistered a timer or a file descriptor. An app that registers them with an event
    /// loop of its own reads them again; one that reads them before each wait needs nothing of this. It does not come
    /// from a plugin in a server, which serves them itself.
    RunLoopChanged,
    /// The plugin's user edited a parameter in the plugin's own window.
    Edit {
        /// The parameter.
        id: ParamId,
        /// What happened to it.
        kind: EditKind,
    },
    /// The edits up to the matching [`EditGroupEnd`](Self::EditGroupEnd) are one change: make one undo step of them.
    EditGroupBegin,
    /// The end of a group of edits.
    EditGroupEnd,
    /// The plugin refused a value set for this parameter, which the host was given after the call that set it had
    /// returned. An out-of-process host raises it, for a VST 3 edit controller; in process the call is refused.
    SetRefused {
        /// The parameter.
        id: ParamId,
    },
}

impl Notice {
    /// What is left of a notice of an inactive plugin's that no take had before an activation: the activation reads the
    /// ports, the parameters, the latency and the tail, so only a reload is left of a restart, and nothing is left of
    /// what says one of those changed.
    ///
    /// ```
    /// use tutti_plugin_types::{Notice, RestartReasons};
    ///
    /// let restart = Notice::Restart(RestartReasons::RELOAD | RestartReasons::PORTS);
    /// let reload = Notice::Restart(RestartReasons::RELOAD);
    /// assert_eq!(restart.before_activation(), Some(reload));
    /// assert_eq!(Notice::PortsRenamed.before_activation(), None);
    /// assert_eq!(Notice::StateDirty.before_activation(), Some(Notice::StateDirty));
    /// ```
    #[must_use]
    pub fn before_activation(&self) -> Option<Notice> {
        match self {
            Notice::Restart(why) => why
                .contains(RestartReasons::RELOAD)
                .then_some(Notice::Restart(RestartReasons::RELOAD)),
            Notice::ParamsChanged { .. } | Notice::PortsRenamed | Notice::TailChanged(_) => None,
            other => Some(other.clone()),
        }
    }
}
