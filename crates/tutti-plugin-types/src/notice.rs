use bitflags::bitflags;
use tutti_param::ParamId;
use tutti_units::{Normalized, Tail};

use crate::EditorSize;

bitflags! {
    /// Why a plugin asks to be restarted. It can be empty, if the plugin gives no reason.
    ///
    /// With the `serde` feature, the flags are saved as their names joined by ` | ` in a text format, and as a `u8` in
    /// a binary one.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    pub struct RestartReasons: u8 {
        /// Close the plugin and load it again. Deactivating and activating it is not enough. Only VST 3 plugins ask for
        /// this.
        const RELOAD = 1 << 0;
        /// The ports changed. Deactivate the plugin, read its ports again, make a new setup and activate it.
        const PORTS = 1 << 1;
        /// The latency changed. Deactivate and activate the plugin to get the new one.
        const LATENCY = 1 << 2;
    }
}

/// What your user did to a parameter in the plugin's window.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum EditKind {
    /// Took hold of a knob. Start recording automation.
    Begin,
    /// Moved it to this value. This can also come without a [`Begin`](Self::Begin).
    Value(Normalized),
    /// Let go of it. Stop recording automation.
    End,
}

// A `Normalized` is never NaN, so equality is reflexive.
impl Eq for EditKind {}

/// Something a plugin tells your app. You get these from `Controller::take_notices` and `Plugin::take_notices`.
///
/// If a plugin says the same thing several times before you take the notices, you get one notice with the latest value.
/// The exceptions are the edits ([`Edit`](Self::Edit), [`EditGroupBegin`](Self::EditGroupBegin) and
/// [`EditGroupEnd`](Self::EditGroupEnd)), which are a sequence whose order matters.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{Notice, RestartReasons};
///
/// /// Whether the plugin has to be closed and loaded again.
/// fn needs_reload(notices: &[Notice]) -> bool {
///     notices.iter().any(|notice| {
///         matches!(notice, Notice::Restart(reasons) if reasons.contains(RestartReasons::RELOAD))
///     })
/// }
/// assert!(!needs_reload(&[Notice::StateDirty]));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Notice {
    /// The plugin asks for a restart. Deactivate and activate it. If the reasons contain [`RestartReasons::RELOAD`],
    /// close it and load it again instead.
    Restart(RestartReasons),
    /// The plugin changed its parameters.
    ParamsChanged {
        /// Values changed, for example because a preset was loaded. Read the values you show again.
        values: bool,
        /// Anything else about the parameters changed, such as names or the list itself. Read the list again, and the
        /// values.
        info: bool,
    },
    /// Ports have new names. If more than the names changed, you also get a [`Restart`](Self::Restart).
    PortsRenamed,
    /// The plugin's tail is now this long. `Controller::activation` still returns the old one.
    TailChanged(Tail),
    /// The plugin's state changed since it was last saved. Mark the project as modified.
    StateDirty,
    /// The plugin wants to process audio. If your app stopped sending it blocks, start again.
    ProcessRequested,
    /// The CLAP plugin has parameter values to report. If your app is not sending it blocks, call `Processor::flush`.
    FlushRequested,
    /// The plugin wants its window to be opened.
    EditorRequested,
    /// The plugin wants its window to have this size. Resize your window, then call `Editor::set_size`.
    ///
    /// You get this only when the plugin asks on another thread than the main one. Otherwise the function you gave to
    /// `Editor::open_in` is called. For a plugin in a server, this is the only way.
    EditorResize(EditorSize),
    /// The plugin's window was closed. If `Editor::is_open` still returns `true`, call `Editor::close`.
    EditorClosed,
    /// The plugin added or removed a timer or a file descriptor. You can ignore this if your main loop reads the
    /// `RunLoop` again before each wait.
    RunLoopChanged,
    /// Your user changed a parameter in the plugin's window.
    Edit {
        /// The parameter.
        id: ParamId,
        /// What your user did.
        kind: EditKind,
    },
    /// The edits from here to [`EditGroupEnd`](Self::EditGroupEnd) belong together. Make them one undo step.
    EditGroupBegin,
    /// Ends a group of edits.
    EditGroupEnd,
    /// The VST 3 plugin rejected a value you set, after `Controller::set` had already returned. Only a plugin in a
    /// server reports this; in your own process `set` fails instead.
    SetRefused {
        /// The parameter.
        id: ParamId,
    },
}

impl Notice {
    /// Returns what is left of a notice when the plugin is activated, or `None` if nothing is. A host uses this.
    ///
    /// An activation reads the ports, parameters, latency and tail again, so notices about those are done. Of a
    /// restart, only the request to reload is left.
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
