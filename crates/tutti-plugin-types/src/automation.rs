use rgb::RGBA8;

/// What your app does with the automation of a parameter, which you tell the plugin with
/// `show_automation`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AutomationState {
    /// The parameter has no automation.
    #[default]
    None,
    /// The parameter has automation, and it is not playing.
    Present,
    /// The automation is playing.
    Playing,
    /// Automation of the parameter is being recorded.
    Recording,
    /// The automation would be playing, but your user is adjusting the parameter.
    Overriding,
}

/// The knob, fader or button of a hardware controller that changes a parameter, which you tell the
/// plugin with `show_mapping`.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::ControlMapping;
///
/// let mapping = ControlMapping {
///     label: Some("K3".into()),
///     description: Some("Knob 3 of your controller".into()),
///     color: None,
/// };
/// # let _ = mapping;
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ControlMapping {
    /// A short text for the plugin to show on the parameter, without a NUL byte.
    pub label: Option<String>,
    /// A longer text, such as for a tooltip, without a NUL byte.
    pub description: Option<String>,
    /// The colour to show it in.
    pub color: Option<RGBA8>,
}
