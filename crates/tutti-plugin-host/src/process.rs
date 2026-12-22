//! The block an app hands [`Processor::process`](crate::Processor::process), what the plugin wrote, and why a block
//! did not run. Nothing here allocates.

use std::fmt;

use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_plugin_types::{Capacity, Error, ErrorKind};
use tutti_rt_metrics::{Counter, CounterWriter};
use tutti_units::{Frame, Losses, Samples};

/// The most audio ports a plugin declares in one direction for the layer to activate it: the list of buffers one block
/// is handed to the binding in lives on the stack, at this capacity.
#[cfg(any(feature = "clap", feature = "vst3"))]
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
    pub(crate) audio_in: &'a [Planes<'c, F>],
    pub(crate) audio_out: &'b mut [PlanesMut<'c, F>],
}

impl<'a, 'b, 'c, F: Float> Process<'a, 'b, 'c, F> {
    /// A block of `frames` frames with no audio views and no steady time.
    #[must_use]
    pub fn new(frames: Samples) -> Self {
        Process {
            frames,
            steady_time: None,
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
            .field("audio_in", &self.audio_in.len())
            .field("audio_out", &self.audio_out.len())
            .finish()
    }
}

/// Where what a plugin writes in a block goes. Build one before the audio starts and hand the same one to every
/// block: its counts are cumulative.
///
/// The layer delivers none of what a plugin writes yet (events and parameter changes): it is counted as lost.
pub struct Output {
    lost: CounterWriter<Losses>,
    lost_read: Counter<Losses>,
}

impl Output {
    /// An output for blocks of an activation with `capacity`. The lists are sized from it.
    #[must_use]
    pub fn new(capacity: &Capacity) -> Output {
        let _ = capacity;
        let (lost, lost_read) = tutti_rt_metrics::counter::<Losses>();
        Output { lost, lost_read }
    }

    /// The events and parameter points plugins wrote into blocks with this output that nothing took: cumulative,
    /// never reset on read. What did not fit the activation's lists is counted by the processor instead
    /// ([`events_lost`](crate::ProcessorCounts::events_lost)).
    #[must_use]
    pub fn lost(&self) -> Losses {
        self.lost_read.get()
    }

    /// Counts `written` items of one block that nothing takes.
    pub(crate) fn drop_written(&mut self, written: usize) {
        if written > 0 {
            self.lost
                .add(Losses::lost(u64::try_from(written).unwrap_or(u64::MAX)));
        }
    }
}

impl fmt::Debug for Output {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Output")
            .field("lost", &self.lost())
            .finish_non_exhaustive()
    }
}

/// Why a block did not run, or a reset did nothing. It is what [`Processor::process`](crate::Processor::process) and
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
    #[cfg_attr(
        not(any(feature = "clap", feature = "vst3")),
        allow(dead_code, reason = "no format is on, so no block runs")
    )]
    pub(crate) fn new(kind: ErrorKind, reason: &'static str) -> ProcessError {
        ProcessError {
            kind,
            reason,
            cause: None,
        }
    }

    #[cfg_attr(
        not(any(feature = "clap", feature = "vst3")),
        allow(dead_code, reason = "no format is on, so no binding fails")
    )]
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

    /// The reason, as `Display` prints it: `"process: <what>"` or `"reset: <what>"`.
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
            #[cfg(not(any(feature = "clap", feature = "vst3")))]
            _ => match *cause {},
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
            #[cfg(not(any(feature = "clap", feature = "vst3")))]
            Some(never) => match never {},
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
