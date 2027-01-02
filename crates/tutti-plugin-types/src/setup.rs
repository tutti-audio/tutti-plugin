use std::num::NonZeroU32;

use tutti_buffers::MaxBlock;
use tutti_units::SampleRate;

use crate::Layout;

/// The most bytes of system exclusive data you can give a plugin in one block. What it sends back
/// has its own limit, [`Capacity::out_sysex_bytes`].
pub const MAX_SYSEX_BYTES: usize = 64 * 1024;

/// Whether a plugin plays in real time or renders to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ProcessMode {
    /// The audio is heard as it is made, so each block has to be ready in time.
    #[default]
    Realtime,
    /// There is no deadline, for example when exporting a song.
    Offline,
}

/// How many events and parameter changes fit in one block.
///
/// The room is reserved when the plugin is activated, because the audio thread must not allocate.
/// What does not fit is refused or counted as lost, and the block is still processed. The defaults
/// are enough for most apps.
///
/// # Examples
///
/// ```
/// use std::num::NonZeroU32;
/// use tutti_plugin_types::Capacity;
///
/// // Room for more automation than the default.
/// let mut capacity = Capacity::default();
/// capacity.param_changes = NonZeroU32::new(16_384).unwrap();
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Capacity {
    /// Events you send to the plugin in one block. The default is 2048. Note Offs have
    /// [`notes`](Self::notes) more places, so one is not lost to a full block.
    pub events: NonZeroU32,
    /// Parameter changes you send in one block. MIDI messages that change a parameter of a VST 3
    /// plugin count too.
    pub param_changes: NonZeroU32,
    /// Events the plugin sends back in one block.
    pub out_events: NonZeroU32,
    /// Bytes of System Exclusive messages the plugin sends back in one block, all messages
    /// together. The default is 64 KiB. A message that does not fit whole in what is left is
    /// dropped, never cut, and counted as lost: see
    /// [`ProcessorCounts::output_lost`](crate::ProcessorCounts::output_lost) and
    /// [`Output::losses`](crate::Output::losses).
    pub out_sysex_bytes: NonZeroU32,
    /// Parameter values the plugin sends back in one block.
    pub out_param_changes: NonZeroU32,
    /// Notes that can sound at the same time with an id. The default is 256.
    ///
    /// So many places of a block are also kept for Note Offs, beyond [`events`](Self::events): a
    /// Note Off for a note the plugin was given has room, as long as no more than this many Note
    /// Offs are pushed to a block that is full.
    pub notes: NonZeroU32,
}

impl Default for Capacity {
    fn default() -> Self {
        const EVENTS: NonZeroU32 = NonZeroU32::new(2048).unwrap();
        Self {
            events: EVENTS,
            param_changes: EVENTS,
            out_events: EVENTS,
            out_sysex_bytes: NonZeroU32::new(MAX_SYSEX_BYTES as u32).unwrap(),
            out_param_changes: EVENTS,
            notes: NonZeroU32::new(256).unwrap(),
        }
    }
}

/// How to activate a plugin: the sample rate, the largest block size, and which audio ports to use.
///
/// # Examples
///
/// ```
/// use tutti_buffers::MaxBlock;
/// use tutti_plugin_types::{Layout, Ports, ProcessMode, Setup};
/// use tutti_units::{SampleRate, Samples};
///
/// # let ports = Ports::default();
/// let mut setup = Setup::new(
///     SampleRate::HZ_48000,
///     MaxBlock::new(Samples::new(512)).unwrap(),
///     Layout::default_for(&ports),
/// );
/// // To export a song rather than play it:
/// setup.mode = ProcessMode::Offline;
///
/// // Or in one expression:
/// let offline = setup.clone().with_mode(ProcessMode::Offline);
/// assert_eq!(offline, setup);
/// ```
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct Setup {
    /// The sample rate.
    pub sample_rate: SampleRate,
    /// The largest block you will send. Blocks may be shorter.
    pub max_block: MaxBlock,
    /// Whether the plugin plays in real time. This is the default.
    pub mode: ProcessMode,
    /// Which audio ports to use, and with which channels.
    pub layout: Layout,
    /// How many events and parameter changes fit in one block.
    pub capacity: Capacity,
}

impl Setup {
    /// Creates a setup for playing in real time, with the default capacity.
    ///
    /// See [`Setup`] for an example.
    #[must_use]
    pub fn new(rate: SampleRate, max_block: MaxBlock, layout: Layout) -> Self {
        Self {
            sample_rate: rate,
            max_block,
            mode: ProcessMode::default(),
            layout,
            capacity: Capacity::default(),
        }
    }

    /// Sets whether the plugin plays in real time.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::MaxBlock;
    /// use tutti_plugin_types::{Layout, ProcessMode, Setup};
    /// use tutti_units::{SampleRate, Samples};
    ///
    /// let max_block = MaxBlock::new(Samples::new(512)).unwrap();
    /// let setup = Setup::new(SampleRate::HZ_48000, max_block, Layout::default())
    ///     .with_mode(ProcessMode::Offline);
    /// assert_eq!(setup.mode, ProcessMode::Offline);
    /// ```
    #[must_use]
    pub fn with_mode(mut self, mode: ProcessMode) -> Self {
        self.mode = mode;
        self
    }

    /// Sets how many events and parameter changes fit in one block.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::num::NonZeroU32;
    /// use tutti_buffers::MaxBlock;
    /// use tutti_plugin_types::{Capacity, Layout, Setup};
    /// use tutti_units::{SampleRate, Samples};
    ///
    /// let mut capacity = Capacity::default();
    /// capacity.param_changes = NonZeroU32::new(16_384).unwrap();
    /// let max_block = MaxBlock::new(Samples::new(512)).unwrap();
    /// let setup = Setup::new(SampleRate::HZ_48000, max_block, Layout::default())
    ///     .with_capacity(capacity);
    /// assert_eq!(setup.capacity, capacity);
    /// ```
    #[must_use]
    pub fn with_capacity(mut self, capacity: Capacity) -> Self {
        self.capacity = capacity;
        self
    }
}
