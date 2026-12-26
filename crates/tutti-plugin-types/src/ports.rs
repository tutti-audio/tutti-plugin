use std::fmt;

use tutti_buffers::{ChannelCount, ChannelMap};

/// The most audio ports a plugin can have in one direction to be activated.
pub const MAX_AUDIO_PORTS: usize = 128;

/// Whether a port is an input or an output of the plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Direction {
    /// The plugin reads from it.
    Input,
    /// The plugin writes to it.
    Output,
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Input => "input",
            Self::Output => "output",
        })
    }
}

/// What an audio port is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PortRole {
    /// The plugin's main input or output.
    Main,
    /// An extra input or output, such as a sidechain.
    Aux,
}

/// An audio input or output of a plugin, such as its main output or a sidechain input. VST 3 calls
/// this a bus.
///
/// Channels that the plugin or [`ChannelMap`] has no names for are a [`ChannelMap::Discrete`] of
/// the right number. You can name them with [`Layout::with`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AudioPort {
    /// The name of the port.
    pub name: String,
    /// Whether this is a main or an extra port.
    pub role: PortRole,
    /// The channels of the port, such as stereo.
    pub channels: ChannelMap,
    /// Whether the port is on unless you say otherwise.
    pub default_active: bool,
}

/// An input or output of a plugin for notes and MIDI. VST 3 calls this an event bus.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EventPort {
    /// The name of the port.
    pub name: String,
    /// How many channels the port has. For CLAP this is always 16.
    pub channels: ChannelCount,
}

/// All inputs and outputs of a plugin, in the plugin's own order.
///
/// A port is identified by its index in its list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Ports {
    /// The audio inputs.
    pub audio_inputs: Vec<AudioPort>,
    /// The audio outputs.
    pub audio_outputs: Vec<AudioPort>,
    /// The inputs for notes and MIDI.
    pub event_inputs: Vec<EventPort>,
    /// The outputs for notes and MIDI.
    pub event_outputs: Vec<EventPort>,
}

/// Why a [`Layout`] is not valid, or does not fit a plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LayoutError {
    /// The layout has entries for a different number of audio ports of a direction than the plugin
    /// declares.
    PortCount {
        /// The direction whose count differs.
        direction: Direction,
        /// How many entries the layout has.
        layout: usize,
        /// How many audio ports of that direction the plugin declares.
        ports: usize,
    },
    /// The layout has no entry at this index.
    NoSuchPort {
        /// The direction asked about.
        direction: Direction,
        /// The index asked for.
        index: usize,
    },
    /// An active port was given no channels; a plugin is never asked for an empty arrangement.
    EmptyPort {
        /// The direction of the port.
        direction: Direction,
        /// The index of the port among the ports of its direction.
        index: usize,
    },
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PortCount {
                direction,
                layout,
                ports,
            } => write!(
                f,
                "the layout has {layout} {direction} entries but the plugin declares {ports} audio {direction} ports"
            ),
            Self::NoSuchPort { direction, index } => {
                write!(f, "the layout has no audio {direction} port {index}")
            }
            Self::EmptyPort { direction, index } => {
                write!(
                    f,
                    "audio {direction} port {index} is active with no channels"
                )
            }
        }
    }
}

impl std::error::Error for LayoutError {}

/// Which of a plugin's audio ports to use, and with which channels.
///
/// [`default_for`](Self::default_for) uses the ports the plugin has on by default, which is right
/// for most apps. With [`new`](Self::new) you choose yourself: for each port, `None` switches it
/// off and `Some` switches it on with those channels. [`with`](Self::with) changes one port of a
/// layout you have.
///
/// # Examples
///
/// Use a plugin in mono, without its sidechain input:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_plugin_types::{AudioPort, Direction, Layout, PortRole, Ports};
///
/// let port = |name: &str, role| AudioPort {
///     name: name.to_owned(),
///     role,
///     channels: ChannelMap::STEREO,
///     default_active: true,
/// };
/// let ports = Ports {
///     audio_inputs: vec![port("In", PortRole::Main), port("Sidechain", PortRole::Aux)],
///     audio_outputs: vec![port("Out", PortRole::Main)],
///     ..Ports::default()
/// };
///
/// let mono = ChannelMap::MONO;
/// let layout = Layout::new(&ports, vec![Some(mono), None], vec![Some(mono)])?;
/// assert_eq!(layout.get(Direction::Input, 0), Some(mono));
/// // The sidechain is off.
/// assert_eq!(layout.get(Direction::Input, 1), None);
///
/// // By default, every port that is on is used, in the plugin's own channels.
/// let default = Layout::default_for(&ports);
/// assert_eq!(default.inputs(), [Some(ChannelMap::STEREO), Some(ChannelMap::STEREO)]);
/// assert!(default.check(&ports).is_ok());
///
/// // A layout saved for this plugin does not fit one without ports.
/// assert!(default.check(&Ports::default()).is_err());
/// # Ok::<(), tutti_plugin_types::LayoutError>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "Parts", into = "Parts"))]
pub struct Layout {
    inputs: Vec<Option<ChannelMap>>,
    outputs: Vec<Option<ChannelMap>>,
}

/// The serde form of a [`Layout`], read back through the empty-channel check.
#[cfg(feature = "serde")]
#[derive(serde::Serialize, serde::Deserialize)]
struct Parts {
    inputs: Vec<Option<ChannelMap>>,
    outputs: Vec<Option<ChannelMap>>,
}

#[cfg(feature = "serde")]
impl From<Layout> for Parts {
    fn from(l: Layout) -> Self {
        Self {
            inputs: l.inputs,
            outputs: l.outputs,
        }
    }
}

#[cfg(feature = "serde")]
impl TryFrom<Parts> for Layout {
    type Error = LayoutError;

    fn try_from(p: Parts) -> Result<Self, LayoutError> {
        Self::unchecked(p.inputs, p.outputs)
    }
}

fn empty_entry(entries: &[Option<ChannelMap>], direction: Direction) -> Result<(), LayoutError> {
    match entries
        .iter()
        .position(|p| p.is_some_and(|m| m.channels() == ChannelCount::EMPTY))
    {
        Some(index) => Err(LayoutError::EmptyPort { direction, index }),
        None => Ok(()),
    }
}

fn default_entries(ports: &[AudioPort]) -> Vec<Option<ChannelMap>> {
    ports
        .iter()
        .map(|p| {
            (p.default_active && p.channels.channels() != ChannelCount::EMPTY).then_some(p.channels)
        })
        .collect()
}

impl Layout {
    fn unchecked(
        inputs: Vec<Option<ChannelMap>>,
        outputs: Vec<Option<ChannelMap>>,
    ) -> Result<Self, LayoutError> {
        empty_entry(&inputs, Direction::Input)?;
        empty_entry(&outputs, Direction::Output)?;
        Ok(Self { inputs, outputs })
    }

    /// Creates a layout with one entry for each audio input and output in `ports`, in the same
    /// order.
    ///
    /// # Errors
    ///
    /// - [`LayoutError::PortCount`]: a list does not have one entry for each port.
    /// - [`LayoutError::EmptyPort`]: a port is switched on with no channels.
    pub fn new(
        ports: &Ports,
        inputs: Vec<Option<ChannelMap>>,
        outputs: Vec<Option<ChannelMap>>,
    ) -> Result<Self, LayoutError> {
        let layout = Self::unchecked(inputs, outputs)?;
        layout.check(ports)?;
        Ok(layout)
    }

    /// Creates the layout that uses the ports the plugin has on by default, with the channels it
    /// offers.
    ///
    /// A port without channels stays off.
    ///
    /// See [`Layout`] for an example.
    #[must_use]
    pub fn default_for(ports: &Ports) -> Self {
        Self {
            inputs: default_entries(&ports.audio_inputs),
            outputs: default_entries(&ports.audio_outputs),
        }
    }

    /// Checks that the layout has one entry for each audio port in `ports`.
    ///
    /// Use it for a layout you saved earlier. See [`Layout`] for an example.
    ///
    /// # Errors
    ///
    /// [`LayoutError::PortCount`] if it does not.
    pub fn check(&self, ports: &Ports) -> Result<(), LayoutError> {
        for (direction, layout, ports) in [
            (
                Direction::Input,
                self.inputs.len(),
                ports.audio_inputs.len(),
            ),
            (
                Direction::Output,
                self.outputs.len(),
                ports.audio_outputs.len(),
            ),
        ] {
            if layout != ports {
                return Err(LayoutError::PortCount {
                    direction,
                    layout,
                    ports,
                });
            }
        }
        Ok(())
    }

    /// Returns the layout with one port changed: `Some` switches it on with those channels, `None`
    /// switches it off.
    ///
    /// Many plugins do not say what their channels are: a port of two is then
    /// [`ChannelMap::Discrete`], and not [`ChannelMap::STEREO`]. Such a port takes the name you
    /// give it here, for the same number of channels.
    ///
    /// # Errors
    ///
    /// - [`LayoutError::NoSuchPort`]: the layout has no port at `index`.
    /// - [`LayoutError::EmptyPort`]: the port is switched on with no channels.
    ///
    /// # Examples
    ///
    /// Switch on a sidechain input that is off by default:
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_plugin_types::{AudioPort, Direction, Layout, PortRole, Ports};
    ///
    /// let port = |role, default_active| AudioPort {
    ///     name: String::new(),
    ///     role,
    ///     channels: ChannelMap::STEREO,
    ///     default_active,
    /// };
    /// let ports = Ports {
    ///     audio_inputs: vec![port(PortRole::Main, true), port(PortRole::Aux, false)],
    ///     ..Ports::default()
    /// };
    /// const SIDECHAIN: usize = 1;
    ///
    /// let layout = Layout::default_for(&ports)
    ///     .with(Direction::Input, SIDECHAIN, Some(ChannelMap::STEREO))?;
    /// assert_eq!(layout.get(Direction::Input, SIDECHAIN), Some(ChannelMap::STEREO));
    /// # Ok::<(), tutti_plugin_types::LayoutError>(())
    /// ```
    ///
    /// Take every output of two channels without names as stereo:
    ///
    /// ```
    /// use tutti_buffers::{ChannelCount, ChannelMap};
    /// use tutti_plugin_types::{AudioPort, Direction, Layout, PortRole, Ports};
    ///
    /// let ports = Ports {
    ///     audio_outputs: vec![AudioPort {
    ///         name: "Output".to_owned(),
    ///         role: PortRole::Main,
    ///         channels: ChannelMap::Discrete(ChannelCount::STEREO),
    ///         default_active: true,
    ///     }],
    ///     ..Ports::default()
    /// };
    ///
    /// let mut layout = Layout::default_for(&ports);
    /// for index in 0..layout.outputs().len() {
    ///     if layout.outputs()[index] == Some(ChannelMap::Discrete(ChannelCount::STEREO)) {
    ///         layout = layout.with(Direction::Output, index, Some(ChannelMap::STEREO))?;
    ///     }
    /// }
    /// assert_eq!(layout.outputs(), [Some(ChannelMap::STEREO)]);
    /// # Ok::<(), tutti_plugin_types::LayoutError>(())
    /// ```
    pub fn with(
        mut self,
        direction: Direction,
        index: usize,
        map: Option<ChannelMap>,
    ) -> Result<Self, LayoutError> {
        let entries = match direction {
            Direction::Input => &mut self.inputs,
            Direction::Output => &mut self.outputs,
        };
        let entry = entries
            .get_mut(index)
            .ok_or(LayoutError::NoSuchPort { direction, index })?;
        *entry = map;
        Self::unchecked(self.inputs, self.outputs)
    }

    /// Returns the entry of each audio input. `None` means that it is off.
    #[must_use]
    pub fn inputs(&self) -> &[Option<ChannelMap>] {
        &self.inputs
    }

    /// Returns the entry of each audio output. `None` means that it is off.
    #[must_use]
    pub fn outputs(&self) -> &[Option<ChannelMap>] {
        &self.outputs
    }

    /// Returns the channels of one port, or `None` if it is off or there is no such port.
    ///
    /// See [`Layout`] for an example.
    #[must_use]
    pub fn get(&self, direction: Direction, index: usize) -> Option<ChannelMap> {
        *match direction {
            Direction::Input => &self.inputs,
            Direction::Output => &self.outputs,
        }
        .get(index)?
    }
}
