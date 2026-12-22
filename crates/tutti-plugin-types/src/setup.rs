use std::num::NonZeroU32;

use tutti_buffers::MaxBlock;
use tutti_units::SampleRate;

use crate::Layout;

/// How a plugin is asked to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ProcessMode {
    /// Blocks arrive at the pace of the audio device; the plugin must not run long.
    #[default]
    Realtime,
    /// Blocks are rendered as fast as the app can, with no deadline.
    Offline,
}

/// How many of each list the layer sizes when a plugin is activated.
///
/// A list the audio thread fills is allocated to its capacity at activation; a push past it is refused and counted,
/// and the block still runs. A count is non-zero: a list that held nothing would refuse everything, and the notice
/// queue's capacity is a channel's, which waits for the reader at zero.
///
/// ```
/// use tutti_plugin_types::Capacity;
///
/// let c = Capacity::default();
/// assert_eq!((c.events.get(), c.notes.get()), (2048, 256));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Capacity {
    /// Input events in one block. The default, 2048, is the per-block cap of the Steinberg Host Checker.
    pub events: NonZeroU32,
    /// Parameter points in one block, the MIDI messages a VST 3 plugin maps to parameters among them.
    pub points: NonZeroU32,
    /// Events the plugin writes in one block.
    pub out_events: NonZeroU32,
    /// Parameter points the plugin writes in one block.
    pub out_points: NonZeroU32,
    /// Notes sounding at once that the layer tracks.
    pub notes: NonZeroU32,
    /// Notices queued from the audio thread to the main thread between two drains.
    pub notices: NonZeroU32,
}

impl Default for Capacity {
    fn default() -> Self {
        const EVENTS: NonZeroU32 = NonZeroU32::new(2048).unwrap();
        Self {
            events: EVENTS,
            points: EVENTS,
            out_events: EVENTS,
            out_points: EVENTS,
            notes: NonZeroU32::new(256).unwrap(),
            notices: NonZeroU32::new(256).unwrap(),
        }
    }
}

/// What a plugin is activated with.
///
/// The float width is no field: activation takes the width as a type and gives a processor of that width.
///
/// ```
/// use tutti_buffers::{ChannelMap, MaxBlock};
/// use tutti_plugin_types::{Layout, Ports, ProcessMode, Setup};
/// use tutti_units::{Samples, SampleRate};
///
/// let mut setup = Setup::new(
///     SampleRate::HZ_48000,
///     MaxBlock::new(Samples::new(512)).unwrap(),
///     Layout::default_for(&Ports::default()),
/// );
/// setup.mode = ProcessMode::Offline;
/// assert!(!setup.flush_with_silent_block);
/// ```
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct Setup {
    /// The sample rate.
    pub rate: SampleRate,
    /// The longest block the plugin will be given.
    pub max_block: MaxBlock,
    /// Whether blocks arrive in real time or offline.
    pub mode: ProcessMode,
    /// Which audio ports are active and with which channels.
    pub layout: Layout,
    /// How large the layer's lists are.
    pub capacity: Capacity,
    /// Flush parameter changes with a short silent block instead of a zero-length one.
    ///
    /// Off by default: a silent block advances the plugin's audio state. It is for plugins that return from a
    /// zero-length process before they read the parameter changes (some DPF plugins).
    pub flush_with_silent_block: bool,
}

impl Setup {
    /// A real-time setup with the default capacities and the zero-length flush.
    #[must_use]
    pub fn new(rate: SampleRate, max_block: MaxBlock, layout: Layout) -> Self {
        Self {
            rate,
            max_block,
            mode: ProcessMode::default(),
            layout,
            capacity: Capacity::default(),
            flush_with_silent_block: false,
        }
    }
}
