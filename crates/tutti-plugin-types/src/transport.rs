use tutti_music::BarPosition;
use tutti_units::{Beat, Bpm, FrameOffset, LoopRange};

/// Where the app's timeline is at the first frame of a block.
///
/// The default is a stopped transport that knows nothing else. A `None` is left out of what the plugin is told.
///
/// ```
/// use tutti_plugin_types::Transport;
/// use tutti_units::Bpm;
///
/// let t = Transport {
///     playing: true,
///     tempo: Bpm::new(96.0),
///     ..Transport::default()
/// };
/// assert_eq!(t.project_time, None);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Transport {
    /// The transport is running.
    pub playing: bool,
    /// The transport is recording.
    pub recording: bool,
    /// The loop, while looping is on.
    pub loop_range: Option<LoopRange>,
    /// The tempo.
    pub tempo: Option<Bpm>,
    /// The place in the bars: the bar, where it starts and its time signature.
    pub bar: Option<BarPosition>,
    /// The position in quarter notes.
    pub beat: Option<Beat>,
    /// The position in frames, negative before the start of the project (pre-roll).
    pub project_time: Option<FrameOffset>,
}
