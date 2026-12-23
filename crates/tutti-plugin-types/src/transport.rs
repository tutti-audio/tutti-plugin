use tutti_music::BarPosition;
use tutti_units::{Beat, Bpm, FrameOffset, LoopRange};

/// Where the playback position is at the start of a block, and how fast it moves.
///
/// Fill in what your app knows and leave the rest at the default.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::Transport;
/// use tutti_units::Bpm;
///
/// let transport = Transport {
///     playing: true,
///     tempo: Bpm::new(96.0),
///     ..Transport::default()
/// };
/// # let _ = transport;
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Transport {
    /// Whether your app is playing.
    pub playing: bool,
    /// Whether your app is recording.
    pub recording: bool,
    /// The part of the song that is repeated, if looping is on.
    pub loop_range: Option<LoopRange>,
    /// The tempo.
    pub tempo: Option<Bpm>,
    /// The current bar: its number, where it starts and its time signature.
    pub bar: Option<BarPosition>,
    /// The position in quarter notes.
    pub beat: Option<Beat>,
    /// The position in samples. It is negative before the start of the song.
    pub project_time: Option<FrameOffset>,
}
