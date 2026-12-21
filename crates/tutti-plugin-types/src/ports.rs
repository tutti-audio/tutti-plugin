use std::fmt;

use tutti_buffers::{ChannelCount, ChannelMap};

/// Which way a port's data flows, as seen from the plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Direction {
    /// Data flows into the plugin.
    Input,
    /// Data flows out of the plugin.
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
pub enum Role {
    /// The plugin's main signal path (CLAP `IS_MAIN`, VST 3 `kMain`).
    Main,
    /// A side input or output, such as a sidechain (a CLAP port that is not main, VST 3 `kAux`).
    Aux,
}

/// One audio port a plugin declares: a CLAP audio port or a VST 3 audio bus.
///
/// Ports stay separate; the layer never flattens several into one. A channel layout the formats name but
/// [`ChannelMap`] has no variant for (LFE2, FuMa ordering, ambisonics past third order) is
/// [`ChannelMap::Discrete`] with the channel count, so the count is never lost.
///
/// ```
/// use tutti_buffers::{ChannelCount, ChannelMap};
/// use tutti_plugin_types::{AudioPort, Role};
///
/// let side = AudioPort {
///     name: "Sidechain".to_owned(),
///     role: Role::Aux,
///     channels: ChannelMap::Discrete(ChannelCount::from(7)),
///     default_active: false,
/// };
/// assert_eq!(side.channels.channels().count(), 7);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AudioPort {
    /// The port's name, as the plugin gives it.
    pub name: String,
    /// Whether the port is main or auxiliary.
    pub role: Role,
    /// The channels the plugin offers on the port.
    pub channels: ChannelMap,
    /// Whether the plugin has the port active unless told otherwise.
    pub default_active: bool,
}

/// One event port a plugin declares: a CLAP note port or a VST 3 event bus.
///
/// An event addresses a port and a channel; a channel at or past [`channels`](Self::channels) is refused where the
/// event is pushed. A VST 3 event bus says its channel count; a CLAP note port has 16.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EventPort {
    /// The port's name, as the plugin gives it.
    pub name: String,
    /// How many channels the port declares.
    pub channels: ChannelCount,
}

/// Every port a plugin declares, in the order it declares them within each direction.
///
/// A port's index is its position in its own list, as in both formats: CLAP's `port_index` counts the input or
/// output ports of a kind, and VST 3 numbers buses per media type and direction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Ports {
    /// The audio input ports.
    pub audio_inputs: Vec<AudioPort>,
    /// The audio output ports.
    pub audio_outputs: Vec<AudioPort>,
    /// The event input ports.
    pub event_inputs: Vec<EventPort>,
    /// The event output ports.
    pub event_outputs: Vec<EventPort>,
}

/// Why a [`Layout`] could not be made or does not fit a [`Ports`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LayoutError {
    /// The layout has entries for a different number of audio ports of a direction than the plugin declares.
    PortCount {
        /// The direction whose count differs.
        direction: Direction,
        /// How many entries the layout has.
        layout: usize,
        /// How many audio ports of that direction the plugin declares.
        ports: usize,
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

/// Which audio ports are active and with which channels: one entry per audio port of a [`Ports`], inputs and outputs
/// apart, each in its list's order.
///
/// `None` leaves the port inactive; `Some(map)` activates it with that channel map, which has at least one channel.
/// [`new`](Self::new) checks the entries against the plugin's ports; a layout read back with the `serde` feature is
/// checked for the empty map only, and [`check`](Self::check) tests it against a plugin's ports.
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_plugin_types::{AudioPort, Layout, Ports, Role};
///
/// let port = AudioPort {
///     name: String::new(),
///     role: Role::Main,
///     channels: ChannelMap::STEREO,
///     default_active: true,
/// };
/// let ports = Ports { audio_inputs: vec![port.clone()], audio_outputs: vec![port], ..Ports::default() };
/// assert!(Layout::new(&ports, vec![], vec![None]).is_err());
/// assert!(Layout::new(&ports, vec![Some(ChannelMap::STEREO)], vec![None]).is_ok());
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

    /// A layout of `ports`' audio ports with the given entries for the inputs and the outputs.
    ///
    /// # Errors
    ///
    /// [`LayoutError::PortCount`] if either list is not one entry per audio port of its direction,
    /// [`LayoutError::EmptyPort`] if an active entry has no channels.
    pub fn new(
        ports: &Ports,
        inputs: Vec<Option<ChannelMap>>,
        outputs: Vec<Option<ChannelMap>>,
    ) -> Result<Self, LayoutError> {
        let layout = Self::unchecked(inputs, outputs)?;
        layout.check(ports)?;
        Ok(layout)
    }

    /// The layout that activates each default-active audio port of `ports` with the channels the plugin offers on it.
    ///
    /// A default-active port that offers no channels stays inactive, since an empty arrangement is never asked for.
    #[must_use]
    pub fn default_for(ports: &Ports) -> Self {
        Self {
            inputs: default_entries(&ports.audio_inputs),
            outputs: default_entries(&ports.audio_outputs),
        }
    }

    /// Tests that the layout has one entry per audio port of `ports`, in each direction.
    ///
    /// # Errors
    ///
    /// [`LayoutError::PortCount`] naming the first direction (inputs, then outputs) whose count differs.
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

    /// The input entries, one per audio input port; `None` is an inactive port.
    #[must_use]
    pub fn inputs(&self) -> &[Option<ChannelMap>] {
        &self.inputs
    }

    /// The output entries, one per audio output port; `None` is an inactive port.
    #[must_use]
    pub fn outputs(&self) -> &[Option<ChannelMap>] {
        &self.outputs
    }

    /// The channels of audio port `index` of `direction`, or `None` if it is inactive or there is no such port.
    #[must_use]
    pub fn get(&self, direction: Direction, index: usize) -> Option<&ChannelMap> {
        match direction {
            Direction::Input => &self.inputs,
            Direction::Output => &self.outputs,
        }
        .get(index)?
        .as_ref()
    }
}
