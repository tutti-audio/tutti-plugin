//! The block an app hands [`Processor::process`](crate::Processor::process), what the plugin wrote, and why a block
//! did not run. Nothing here allocates.

use std::fmt;
use std::num::NonZeroU32;

use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_plugin_types::{Capacity, Error, ErrorKind, OutEvent, ParamChange, Transport};
use tutti_rt_metrics::{Counter, CounterWriter};
use tutti_units::{Frame, Losses, Samples};

/// The most audio ports a plugin declares in one direction for the layer to activate it: the list of buffers one block
/// is handed to the binding in lives on the stack, at this capacity.
pub(crate) const MAX_AUDIO_PORTS: usize = 128;

/// One block: build it with [`new`](Self::new) and the methods below, and hand it to
/// [`Processor::process`](crate::Processor::process).
///
/// The audio views are positional and are one per **active** port, in the order the ports are declared: an inactive
/// port takes no view, and the layer gives the plugin silence for an inactive input and discards what it writes to an
/// inactive output. Each view holds exactly `frames` frames and the channels the activation's layout gives its port.
///
/// ```
/// use tutti_buffers::{ChannelCount, Planes, PlanesMut};
/// use tutti_plugin_host::Process;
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
pub struct Process<'a, 'b, 'c, F: Float> {
    pub(crate) frames: Samples,
    pub(crate) steady_time: Option<Frame>,
    pub(crate) transport: Option<Transport>,
    pub(crate) audio_in: &'a [Planes<'c, F>],
    pub(crate) audio_out: &'b mut [PlanesMut<'c, F>],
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
    /// until [`Processor::reset`](crate::Processor::reset).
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
    /// A value the format cannot carry refuses the block with [`ErrorKind::InvalidInput`], and nothing is clamped: a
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
/// each [`process`](crate::Processor::process) and [`flush`](crate::Processor::flush) replaces its lists, and its count
/// is cumulative.
///
/// [`events`](Self::events) are the notes and MIDI channel voice messages the plugin wrote (VST 3's key pressure and
/// legacy controller events are MIDI messages here), and [`params`](Self::params) the parameter values, each list in
/// offset order. A CLAP plugin's edits (a gesture, and the values it writes inside one) are not here but in
/// [`Controller::take_notices`](crate::Controller::take_notices). What a plugin writes that neither list holds and that
/// is no edit is counted in [`lost`](Self::lost): a note expression, a system exclusive or system message, a value for
/// one note, a value or gesture of a parameter the plugin did not declare, a value outside its range, a gesture event
/// out of turn, and a CLAP note-off that names no one key.
///
/// ```
/// use tutti_plugin_host::Output;
/// use tutti_plugin_types::{Capacity, OutEvent};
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
    lost: CounterWriter<Losses>,
    lost_read: Counter<Losses>,
}

impl Output {
    /// An output for blocks of an activation with `capacity`: room for [`Capacity::out_events`] events and
    /// [`Capacity::out_points`] parameter values a block.
    #[must_use]
    pub fn new(capacity: &Capacity) -> Output {
        let size = |n: NonZeroU32| usize::try_from(n.get()).unwrap_or(usize::MAX);
        let (most_events, most_params) = (size(capacity.out_events), size(capacity.out_points));
        let (lost, lost_read) = tutti_rt_metrics::counter::<Losses>();
        Output {
            events: Vec::with_capacity(most_events),
            most_events,
            params: Vec::with_capacity(most_params),
            most_params,
            lost,
            lost_read,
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
        self.lost_read.get()
    }

    pub(crate) fn clear(&mut self) {
        self.events.clear();
        self.params.clear();
    }

    /// Appends an event; the binding gives them in offset order.
    pub(crate) fn push_event(&mut self, offset: Samples, event: OutEvent) {
        if self.events.len() < self.most_events {
            self.events.push(Timed::new(offset, event));
        } else {
            self.lose();
        }
    }

    pub(crate) fn push_param(&mut self, offset: Samples, change: ParamChange) {
        if self.params.len() < self.most_params {
            self.params.push(Timed::new(offset, change));
        } else {
            self.lose();
        }
    }

    /// Puts the values in offset order, those at one offset in id order: for a format that gives them a parameter at a
    /// time, and no two of one parameter at one offset.
    #[cfg(feature = "vst3")]
    pub(crate) fn sort_params(&mut self) {
        self.params
            .sort_unstable_by_key(|change| (change.offset, change.value.id));
    }

    /// Counts one item of a block that neither list takes.
    pub(crate) fn lose(&mut self) {
        self.lost.add(Losses::lost(1));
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

/// Why a block did not run, a flush failed or a reset did nothing. It is what
/// [`Processor::process`](crate::Processor::process), [`Processor::flush`](crate::Processor::flush) and
/// [`Processor::reset`](crate::Processor::reset) return, and unlike
/// [`Error`] it is built without allocating: the reason is fixed text and the binding's own error, the
/// [`source`](std::error::Error::source), is held by value. Off the audio thread, `?` turns it into an [`Error`]
/// (which allocates).
///
/// The caller writes silence to the outputs of a block that returned one.
#[derive(Debug)]
pub struct ProcessError {
    kind: ErrorKind,
    reason: &'static str,
    cause: Option<Cause>,
}

#[derive(Debug)]
pub(crate) enum Cause {
    #[cfg(feature = "clap")]
    Clap(tutti_clap::Error),
    #[cfg(feature = "vst3")]
    Vst3(tutti_vst3::Error),
}

impl ProcessError {
    pub(crate) fn new(kind: ErrorKind, reason: &'static str) -> ProcessError {
        ProcessError {
            kind,
            reason,
            cause: None,
        }
    }

    pub(crate) fn caused(kind: ErrorKind, reason: &'static str, cause: Cause) -> ProcessError {
        ProcessError {
            kind,
            reason,
            cause: Some(cause),
        }
    }

    /// What the caller acts on.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The reason, as `Display` prints it: `"process: <what>"`, `"flush: <what>"` or `"reset: <what>"`.
    pub fn reason(&self) -> &'static str {
        self.reason
    }
}

impl fmt::Display for ProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason)
    }
}

impl std::error::Error for ProcessError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause.as_ref().map(|cause| match cause {
            #[cfg(feature = "clap")]
            Cause::Clap(error) => error as &(dyn std::error::Error + 'static),
            #[cfg(feature = "vst3")]
            Cause::Vst3(error) => error as &(dyn std::error::Error + 'static),
        })
    }
}

impl From<ProcessError> for Error {
    fn from(failed: ProcessError) -> Error {
        let error = Error::new(failed.kind, failed.reason);
        match failed.cause {
            None => error,
            #[cfg(feature = "clap")]
            Some(Cause::Clap(cause)) => error.with_source(cause),
            #[cfg(feature = "vst3")]
            Some(Cause::Vst3(cause)) => error.with_source(cause),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_error_becomes_an_error_with_its_kind_and_reason() {
        let error = Error::from(ProcessError::new(ErrorKind::Gone, "process: gone"));
        assert_eq!(error.kind(), ErrorKind::Gone);
        assert_eq!(error.reason(), "process: gone");
    }
}
