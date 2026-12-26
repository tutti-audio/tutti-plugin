use tutti_buffers::ChannelCount;

/// The id a plugin gives one of its port configurations. You get it from a [`PortConfig`] and give
/// it to `select_port_config`.
///
/// The number has no meaning outside the plugin that gave it.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::PortConfigId;
///
/// assert_eq!(PortConfigId::new(2).get(), 2);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(transparent)
)]
pub struct PortConfigId(u32);

impl PortConfigId {
    /// Creates a `PortConfigId` from the number a plugin uses for a configuration.
    ///
    /// See [`PortConfigId`] for an example.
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

/// A set of audio ports a plugin offers ready-made, such as "Stereo" or "16 outputs". You get these
/// from `port_configs`.
///
/// It says how many ports there are and how many channels the main ones have. The plugin's other
/// ports are read after you select it.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::PortConfig;
///
/// /// The configuration with the most outputs.
/// fn most_outputs(configs: &[PortConfig]) -> Option<&PortConfig> {
///     configs.iter().max_by_key(|config| config.audio_outputs)
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PortConfig {
    /// The id to select it by.
    pub id: PortConfigId,
    /// The name, to show to your user.
    pub name: String,
    /// How many audio inputs it has.
    pub audio_inputs: usize,
    /// How many audio outputs it has.
    pub audio_outputs: usize,
    /// The channels of its main input, or `None` when it has no main input.
    pub main_input: Option<ChannelCount>,
    /// The channels of its main output, or `None` when it has no main output.
    pub main_output: Option<ChannelCount>,
}
