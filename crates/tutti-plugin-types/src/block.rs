//! The block an app hands a processor, and what the plugin wrote in it. Nothing here allocates after
//! [`Output::new`].

use std::fmt;
use std::num::NonZeroU32;

use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_units::{Frame, Losses, Samples};

use crate::{Capacity, OutEvent, ParamChange, Transport};

/// One block: build it with [`new`](Self::new) and the methods below, and hand it to a host's processor
/// (`Processor::process`). A host reads the fields.
///
/// The audio views are positional and are one per **active** port, in the order the ports are declared: an inactive
/// port takes no view, and the layer gives the plugin silence for an inactive input and discards what it writes to an
/// inactive output. Each view holds exactly `frames` frames and the channels the activation's layout gives its port.
///
/// ```
/// use tutti_buffers::{ChannelCount, Planes, PlanesMut};
/// use tutti_plugin_types::Process;
/// use tutti_units::{Frame, Samples};
///
/// let (left_right, mut out) = ([0.0_f32; 2 * 64], [0.0_f32; 2 * 64]);
/// let inputs = [Planes::new(&left_right, ChannelCount::STEREO)?];
/// let mut outputs = [PlanesMut::new(&mut out, ChannelCount::STEREO)?];
/// let block = Process::<f32>::new(Samples::new(64))
///     .steady_time(Frame::new(0))
///     .audio_in(&inputs)
///     .audio_out(&mut outputs);
/// # let _ = block;
/// # Ok::<(), tutti_buffers::BufferError>(())
/// ```
#[non_exhaustive]
pub struct Process<'a, 'b, 'c, F: Float> {
    /// How long the block is, as [`new`](Self::new) was given it.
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
    /// A block of `frames` frames with no audio views, no steady time and no transport.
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

    /// The steady sample counter at the block's start: it only goes forward, and it does not stop or loop with the
    /// transport. CLAP's `steady_time`, VST 3 `continousTimeSamples`. A CLAP plugin refuses a time that goes backward
    /// until a reset (`Processor::reset`).
    #[must_use]
    pub fn steady_time(mut self, time: Frame) -> Self {
        self.steady_time = Some(time);
        self
    }

    /// Where the app's timeline is at the block's first frame. It holds for this block alone: without it a CLAP plugin
    /// is given no transport, which its header reads as a free running host, and a VST 3 plugin a stopped transport at
    /// project time 0 with nothing else known.
    ///
    /// A `None` is not told: its flag is left unset. VST 3 has no unknown project time, so it is told 0.
    ///
    /// CLAP takes the position in beats and the bar in one, so a plugin is told them when both
    /// [`beat`](Transport::beat) and [`bar`](Transport::bar) are known, and neither otherwise (nor the loop in beats);
    /// the time signature goes with the bar alone. It also takes the loop in seconds, beside the project time: it is
    /// worked out from the position by the block's tempo, which is exact while the tempo is constant, and left out
    /// without a tempo or a beat.
    ///
    /// A value the format cannot carry refuses the block with [`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput), and nothing is clamped: a
    /// position that is not finite, and for CLAP a position or loop bound outside its fixed point (about 4.29 billion
    /// beats or seconds) or a bar number outside `i32`.
    #[must_use]
    pub fn transport(mut self, transport: Transport) -> Self {
        self.transport = Some(transport);
        self
    }

    /// The input views, one per active input port.
    #[must_use]
    pub fn audio_in(mut self, inputs: &'a [Planes<'c, F>]) -> Self {
        self.audio_in = inputs;
        self
    }

    /// The output views, one per active output port. The plugin writes them; a block that returns an error leaves them
    /// meaningless, and the caller writes silence.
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

/// Where what a plugin writes in a block goes. Build one before the audio starts and hand the same one to every block:
/// each `process` and `flush` of a processor replaces its lists, and its count is cumulative.
///
/// A host fills it: [`clear`](Self::clear) at the start of a block, then [`push_event`](Self::push_event) and
/// [`push_param`](Self::push_param) in offset order. Both lists have their capacity from [`new`](Self::new), and nothing
/// allocates after it: what does not fit is counted in [`lost`](Self::lost).
///
/// [`events`](Self::events) are the notes and MIDI channel voice messages the plugin wrote (VST 3's key pressure and
/// legacy controller events are MIDI messages here), and [`params`](Self::params) the parameter values, each list in
/// offset order. A CLAP plugin's edits (a gesture, and the values it writes inside one) are not here but in
/// a controller's notices (`Controller::take_notices`). What a plugin writes that neither list holds and that
/// is no edit is counted in [`lost`](Self::lost): a note expression, a system exclusive or system message, a value for
/// one note, a value or gesture of a parameter the plugin did not declare, a value outside its range, a gesture event
/// out of turn, and a CLAP note-off that names no one key.
///
/// ```
/// use tutti_plugin_types::{Capacity, OutEvent, Output};
///
/// let out = Output::new(&Capacity::default());
/// // After `processor.process(block, &mut out)`:
/// for event in out.events() {
///     if let OutEvent::NoteOn { key, .. } = event.value {
///         let _ = (event.offset, key);
///     }
/// }
/// for change in out.params() {
///     let _ = (change.offset, change.value.id, change.value.value);
/// }
/// assert_eq!(out.events().len(), 0);
/// ```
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
    /// An output for blocks of an activation with `capacity`: room for [`Capacity::out_events`] events and
    /// [`Capacity::out_points`] parameter values a block.
    #[must_use]
    pub fn new(capacity: &Capacity) -> Output {
        let size = |n: NonZeroU32| usize::try_from(n.get()).unwrap_or(usize::MAX);
        let (most_events, most_params) = (size(capacity.out_events), size(capacity.out_points));
        Output {
            events: Vec::with_capacity(most_events),
            most_events,
            params: Vec::with_capacity(most_params),
            most_params,
            lost: Losses::ZERO,
        }
    }

    /// The events of the last block, in offset order.
    #[must_use]
    pub fn events(&self) -> &[Timed<OutEvent>] {
        &self.events
    }

    /// The parameter values of the last block, in offset order, every point the plugin wrote outside a gesture: the
    /// parameter has `value` at `offset`.
    #[must_use]
    pub fn params(&self) -> &[Timed<ParamChange>] {
        &self.params
    }

    /// The events and parameter points plugins wrote into blocks with this output that it does not hold: cumulative,
    /// never reset on read. It counts what a list had no room for and what neither list carries. What did not fit the
    /// activation's own lists is counted by the processor instead
    /// ([`events_lost`](crate::ProcessorCounts::events_lost)).
    #[must_use]
    pub fn lost(&self) -> Losses {
        self.lost
    }

    /// Empties both lists, keeping their room. The count stays.
    pub fn clear(&mut self) {
        self.events.clear();
        self.params.clear();
    }

    /// Appends an event, `offset` frames into the block, no earlier than the last one. With the list full it is counted
    /// in [`lost`](Self::lost) instead.
    pub fn push_event(&mut self, offset: Samples, event: OutEvent) {
        if self.events.len() < self.most_events {
            self.events.push(Timed::new(offset, event));
        } else {
            self.add_lost(Losses::lost(1));
        }
    }

    /// Appends a parameter value, `offset` frames into the block, no earlier than the last one unless
    /// [`sort_params`](Self::sort_params) follows. With the list full it is counted in [`lost`](Self::lost) instead.
    pub fn push_param(&mut self, offset: Samples, change: ParamChange) {
        if self.params.len() < self.most_params {
            self.params.push(Timed::new(offset, change));
        } else {
            self.add_lost(Losses::lost(1));
        }
    }

    /// Puts the values in offset order, those at one offset in id order: for a host that is given them a parameter at a
    /// time, and no two of one parameter at one offset. It does not allocate.
    pub fn sort_params(&mut self) {
        self.params
            .sort_unstable_by_key(|change| (change.offset, change.value.id));
    }

    /// Adds to [`lost`](Self::lost): what a plugin wrote that neither list takes.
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
