//! A block of audio for a plugin, and what the plugin sends back.

use std::fmt;
use std::num::NonZeroU32;

use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_units::{Frame, Losses, Samples};

use crate::{Capacity, OutEvent, ParamChange, Transport};

/// One block of audio for a plugin to process: how long it is, and the buffers to read and write.
///
/// Pass one buffer for each **active** port, in the order the plugin lists its ports. Leave out inactive ports. Each
/// buffer has exactly `frames` samples per channel, and the channels the [`Layout`](crate::Layout) gives its port. For
/// a plugin in a server, set only the inputs here, and pass the outputs to `Processor::recv_deadline`.
///
/// # Examples
///
/// A block with one stereo input and one stereo output:
///
/// ```
/// use tutti_buffers::{ChannelCount, Planes, PlanesMut};
/// use tutti_plugin_types::Process;
/// use tutti_units::Samples;
///
/// const BLOCK_SIZE: usize = 64;
///
/// // All the samples of the left channel, then all those of the right.
/// let input = [0.0_f32; 2 * BLOCK_SIZE];
/// let mut output = [0.0_f32; 2 * BLOCK_SIZE];
///
/// let inputs = [Planes::new(&input, ChannelCount::STEREO)?];
/// let mut outputs = [PlanesMut::new(&mut output, ChannelCount::STEREO)?];
/// let block = Process::new(Samples::new(BLOCK_SIZE))
///     .audio_in(&inputs)
///     .audio_out(&mut outputs);
/// # let _ = block;
/// # Ok::<(), tutti_buffers::BufferError>(())
/// ```
#[non_exhaustive]
pub struct Process<'a, 'b, 'c, F: Float> {
    /// The length of the block, in samples per channel.
    pub frames: Samples,
    /// The [steady time](Self::steady_time), if told.
    pub steady_time: Option<Frame>,
    /// The [transport](Self::transport), if told.
    pub transport: Option<Transport>,
    /// The [input views](Self::audio_in).
    pub audio_in: &'a [Planes<'c, F>],
    /// The [output views](Self::audio_out).
    pub audio_out: &'b mut [PlanesMut<'c, F>],
}

impl<'a, 'b, 'c, F: Float> Process<'a, 'b, 'c, F> {
    /// Creates a block of `frames` samples per channel, with no buffers.
    #[must_use]
    pub fn new(frames: Samples) -> Self {
        Process {
            frames,
            steady_time: None,
            transport: None,
            audio_in: &[],
            audio_out: &mut [],
        }
    }

    /// Sets how many samples your app has processed so far.
    ///
    /// Unlike the position in the song, this only goes forward: it does not stop or jump back when playback does. A
    /// CLAP plugin refuses a time that goes backward, unless you reset the processor first.
    #[must_use]
    pub fn steady_time(mut self, time: Frame) -> Self {
        self.steady_time = Some(time);
        self
    }

    /// Tells the plugin where the playback position is at the start of this block, and the tempo.
    ///
    /// Plugins use it to stay in time with your song. It is only for this block, so pass it with every one.
    ///
    /// # Format details
    ///
    /// - Without a transport, a CLAP plugin assumes that the app has no timeline, and a VST 3 plugin that playback is
    ///   stopped at 0.
    /// - A field that is `None` is left out. VST 3 cannot leave out the project time, so it gets 0.
    /// - A CLAP plugin gets the position in beats, the loop in beats and the bar only if both [`beat`](Transport::beat)
    ///   and [`bar`](Transport::bar) are set. The time signature needs only the bar.
    /// - If the project time, the tempo and [`beat`](Transport::beat) are set, a CLAP plugin also gets the loop in
    ///   seconds, worked out with the tempo of this block. This is exact only if the tempo does not change.
    /// - The block fails with [`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput) if a position is infinite or
    ///   NaN, or, for CLAP, beyond about 4.29 billion beats or seconds or a bar number that does not fit in an `i32`.
    #[must_use]
    pub fn transport(mut self, transport: Transport) -> Self {
        self.transport = Some(transport);
        self
    }

    /// Sets the audio the plugin reads: one buffer for each active input port.
    #[must_use]
    pub fn audio_in(mut self, inputs: &'a [Planes<'c, F>]) -> Self {
        self.audio_in = inputs;
        self
    }

    /// Sets where the plugin writes its audio: one buffer for each active output port.
    ///
    /// If the block fails, the contents are meaningless: fill the buffers with silence.
    #[must_use]
    pub fn audio_out(mut self, outputs: &'b mut [PlanesMut<'c, F>]) -> Self {
        self.audio_out = outputs;
        self
    }
}

impl<F: Float> fmt::Debug for Process<'_, '_, '_, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Process")
            .field("frames", &self.frames)
            .field("steady_time", &self.steady_time)
            .field("transport", &self.transport)
            .field("audio_in", &self.audio_in.len())
            .field("audio_out", &self.audio_out.len())
            .finish()
    }
}

/// What a plugin says after a block about whether it needs more blocks.
///
/// A plugin that needs no more blocks can be left out of your processing until it has something to do again. You can
/// also keep processing it.
///
/// # Format details
///
/// These are CLAP's four answers. A VST 3 plugin has none, so its answer is always [`Continue`](Self::Continue): to
/// leave one out, look at its tail and at whether its input is silent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum ProcessStatus {
    /// Keep processing.
    Continue,
    /// Keep processing while the input is not silent.
    ContinueIfNotQuiet,
    /// The plugin is producing its tail: keep processing until the tail is over.
    Tail,
    /// Nothing to do: you can stop until there is input or an event, or the plugin sends
    /// [`Notice::ProcessRequested`](crate::Notice::ProcessRequested).
    Sleep,
}

/// The notes, MIDI messages and parameter values a plugin sends back.
///
/// Create one before the audio starts and pass it to every block. Each block replaces what is in it. It never allocates
/// after it was created, so there is a limit to what fits; the rest is counted in [`lost`](Self::lost).
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{Capacity, OutEvent, Output};
///
/// let output = Output::new(&Capacity::default());
///
/// // ... `processor.process(block, &mut output)` ...
///
/// for event in output.events() {
///     if let OutEvent::NoteOn { key, .. } = event.value {
///         println!("{key:?} starts at sample {}", event.offset.get());
///     }
/// }
/// for change in output.params() {
///     println!("{:?} is now {:?}", change.value.id, change.value.value);
/// }
/// ```
///
/// # Details
///
/// - When your user moves a knob in the plugin's window, that is not in here. You get it from
///   `Controller::take_notices`.
/// - These are never in the lists, and are counted in [`lost`](Self::lost): note expressions, system messages including
///   SysEx, a value for a single note, a value or knob movement of a parameter the plugin does not have, a value
///   outside its range, a knob movement that ends before it begins, and a CLAP note-off that is not for one key.
/// - VST 3 key pressure and controller events are MIDI messages here.
pub struct Output {
    /// Never longer than `most_events`.
    events: Vec<Timed<OutEvent>>,
    most_events: usize,
    /// Never longer than `most_params`.
    params: Vec<Timed<ParamChange>>,
    most_params: usize,
    lost: Losses,
}

impl Output {
    /// Creates an empty output with the room `capacity` asks for: [`Capacity::out_events`] events and
    /// [`Capacity::out_param_changes`] parameter values for each block.
    #[must_use]
    pub fn new(capacity: &Capacity) -> Output {
        let size = |n: NonZeroU32| usize::try_from(n.get()).unwrap_or(usize::MAX);
        let (most_events, most_params) =
            (size(capacity.out_events), size(capacity.out_param_changes));
        Output {
            events: Vec::with_capacity(most_events),
            most_events,
            params: Vec::with_capacity(most_params),
            most_params,
            lost: Losses::ZERO,
        }
    }

    /// Returns the notes and MIDI messages of the last block, in the order they happen.
    #[must_use]
    pub fn events(&self) -> &[Timed<OutEvent>] {
        &self.events
    }

    /// Returns the parameter values the plugin changed in the last block, in the order they happen.
    #[must_use]
    pub fn params(&self) -> &[Timed<ParamChange>] {
        &self.params
    }

    /// Returns how many events and values did not end up in this output, since it was created.
    ///
    /// What the processor itself had no room for is counted in [`output_lost`](crate::ProcessorCounts::output_lost)
    /// instead.
    #[must_use]
    pub fn lost(&self) -> Losses {
        self.lost
    }

    /// Empties both lists. The room and the count of [`lost`](Self::lost) items stay. A host calls this before each
    /// block.
    pub fn clear(&mut self) {
        self.events.clear();
        self.params.clear();
    }

    /// Adds an event at `offset` samples into the block. A host calls this, in the order the events happen.
    ///
    /// If the list is full, the event is counted in [`lost`](Self::lost).
    pub fn push_event(&mut self, offset: Samples, event: OutEvent) {
        if self.events.len() < self.most_events {
            self.events.push(Timed::new(offset, event));
        } else {
            self.add_lost(Losses::lost(1));
        }
    }

    /// Adds a parameter value at `offset` samples into the block. A host calls this, in the order the changes happen,
    /// or calls [`sort_params`](Self::sort_params) at the end.
    ///
    /// If the list is full, the value is counted in [`lost`](Self::lost).
    pub fn push_param(&mut self, offset: Samples, change: ParamChange) {
        if self.params.len() < self.most_params {
            self.params.push(Timed::new(offset, change));
        } else {
            self.add_lost(Losses::lost(1));
        }
    }

    /// Sorts the values by when they happen, and those at the same time by id. It does not allocate.
    ///
    /// Values of the same parameter at the same offset may end up in any order.
    pub fn sort_params(&mut self) {
        self.params
            .sort_unstable_by_key(|change| (change.offset, change.value.id));
    }

    /// Adds to the count of [`lost`](Self::lost) items. A host calls this.
    pub fn add_lost(&mut self, losses: Losses) {
        self.lost += losses;
    }
}

impl fmt::Debug for Output {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Output")
            .field("events", &self.events.len())
            .field("params", &self.params.len())
            .field("lost", &self.lost())
            .finish()
    }
}
