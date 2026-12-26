use tutti_param::ParamId;
use tutti_units::Normalized;

/// What a state is for, which a plugin may save and restore differently: a preset often leaves out
/// what belongs to one song.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::StatePurpose;
///
/// // The user picked "Save preset" in your menu.
/// let preset_menu = true;
/// let purpose = if preset_menu {
///     StatePurpose::Preset
/// } else {
///     StatePurpose::Project
/// };
/// assert_eq!(purpose, StatePurpose::Preset);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum StatePurpose {
    /// The plugin as it is in a project or song.
    Project,
    /// A preset, to use in another project or on another track.
    Preset,
}

/// The saved state of a plugin: the data the plugin wrote, and any parameter values it had not
/// received yet.
///
/// Store all of it in a project or a preset. It does not say which plugin it is for, so store the
/// plugin's id beside it. With the `serde` feature you can save it in any format you like.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::State;
///
/// // What your project file held, given back to a plugin with `restore`.
/// let state = State::new(vec![1, 2, 3]);
/// assert!(state.pending.is_empty());
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct State {
    /// The plugin's own data. Do not change it.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub component: Vec<u8>,
    /// The data of a VST 3 plugin's edit controller, the part that goes with its window. It is
    /// `None` for a plugin with no edit controller, and empty if the controller has nothing to
    /// save.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub controller: Option<Vec<u8>>,
    /// Parameter values that the plugin may not have received yet when it was saved, so that they
    /// may be missing from [`component`](Self::component).
    pub pending: Vec<(ParamId, Normalized)>,
}

impl State {
    /// Creates a state from a plugin's own data.
    ///
    /// See [`State`] for an example.
    #[must_use]
    pub fn new(component: Vec<u8>) -> State {
        State {
            component,
            controller: None,
            pending: Vec::new(),
        }
    }
}
