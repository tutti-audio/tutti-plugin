use tutti_param::ParamId;
use tutti_units::Normalized;

/// A plugin's state as it was saved: the plugin's own bytes, and the values set for it that it had not taken.
///
/// The bytes are as the plugin wrote them, with no format, version or plugin id of the layer's around them. A plugin is
/// loaded by its id before its state can be restored, so the app keeps that id beside the state. With the `serde`
/// feature the value serializes, the bytes as bytes, in whatever format the app picks.
///
/// ```
/// use tutti_plugin_types::State;
///
/// let state = State::new(vec![1, 2, 3]);
/// assert!(state.controller.is_none() && state.unapplied.is_empty());
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct State {
    /// The CLAP plugin's state, or the VST 3 component's.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub component: Vec<u8>,
    /// The VST 3 edit controller's own state, for a plugin whose controller is an object of its own; `None` for any
    /// other plugin. Empty when the controller has none to give.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub controller: Option<Vec<u8>>,
    /// The values the app or the plugin's user set that the plugin had not taken when it was saved, so that
    /// [`component`](Self::component) may not hold them.
    pub unapplied: Vec<(ParamId, Normalized)>,
}

impl State {
    /// A state of `component` alone.
    #[must_use]
    pub fn new(component: Vec<u8>) -> State {
        State {
            component,
            controller: None,
            unapplied: Vec::new(),
        }
    }
}
