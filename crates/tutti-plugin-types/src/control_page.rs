use tutti_param::ParamId;

/// The id a CLAP plugin gives one of its control pages. You get it from a [`ControlPage`], and from
/// the plugin in a [`Notice::ControlPageSuggested`](crate::Notice::ControlPageSuggested).
///
/// The number has no meaning outside the plugin that gave it.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::ControlPageId;
///
/// assert_eq!(ControlPageId::new(3).get(), 3);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(transparent)
)]
pub struct ControlPageId(u32);

impl ControlPageId {
    /// Creates a `ControlPageId` from the number a plugin uses for a page.
    ///
    /// See [`ControlPageId`] for an example.
    #[must_use]
    pub const fn new(id: u32) -> Self {
        Self(id)
    }

    /// Returns the number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// Parameters a plugin puts together for the knobs of a hardware controller. You get these from
/// `control_pages`.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{ControlPage, ParamId};
///
/// /// The parameter to change when your user turns a knob.
/// fn param_of(page: &ControlPage, knob: usize) -> Option<ParamId> {
///     page.params.get(knob).copied().flatten()
/// }
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ControlPage {
    /// The page's id, for a CLAP plugin.
    pub id: Option<ControlPageId>,
    /// The section of the plugin the page is about, such as "Filter". Empty if the plugin names
    /// none.
    pub section: String,
    /// The page's name, to show to your user. Empty if the plugin gives none.
    pub name: String,
    /// The parameter of each knob, in order. A `None` is a knob to leave unused. Expect eight
    /// knobs, though a VST 3 plugin or an Audio Unit can give another number.
    pub params: Vec<Option<ParamId>>,
    /// Whether the page is about the loaded preset and not about the plugin.
    pub is_for_preset: bool,
}
