//! A plugin that does not play the slot's samples plays the other width: its processor, and the
//! buffers its blocks are converted into. Every other call is the same for both.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Instant;

use arrayvec::ArrayVec;
use tutti_buffers::{Float, FloatWidth, Planes, PlanesMut, convert};
use tutti_events::Timed;
use tutti_plugin_types::{
    Accepts, Deactivated, Error, ErrorKind, Event, Failed, Output, ParamChange, ParamModulation,
    Process, ProcessError, ProcessStatus, ProcessorCounts, PushError, Setup,
};

use crate::Instance;

/// No plugin has more audio ports in a direction than its hosting takes.
const MOST_PORTS: usize = 128;

/// The processor of the instance that plays.
pub(crate) enum AnyProcessor<P: Instance, F: Float> {
    /// It takes the slot's samples.
    Own(P::Processor<F>),
    Single(Converted<P, f32>),
    Double(Converted<P, f64>),
}

/// A processor of the other width than the slot's.
pub(crate) struct Converted<P: Instance, G: Float> {
    processor: P::Processor<G>,
    buffers: Buffers<G>,
}

/// One call, the same for both widths.
macro_rules! each {
    ($any:expr, $method:ident $(, $argument:expr)*) => {
        match $any {
            AnyProcessor::Own(processor) => P::$method::<F>(processor $(, $argument)*),
            AnyProcessor::Single(Converted { processor, .. }) => {
                P::$method::<f32>(processor $(, $argument)*)
            }
            AnyProcessor::Double(Converted { processor, .. }) => {
                P::$method::<f64>(processor $(, $argument)*)
            }
        }
    };
}

impl<P: Instance, F: Float> AnyProcessor<P, F> {
    pub(crate) fn is_converting(&self) -> bool {
        !matches!(self, AnyProcessor::Own(_))
    }

    pub(crate) fn accepts(&self) -> &Accepts {
        each!(self, accepts)
    }

    pub(crate) fn push_event<'a>(
        &mut self,
        event: Timed<Event<'a>>,
    ) -> Result<(), PushError<Timed<Event<'a>>>> {
        each!(self, push_event, event)
    }

    pub(crate) fn push_param(
        &mut self,
        change: Timed<ParamChange>,
    ) -> Result<(), PushError<Timed<ParamChange>>> {
        each!(self, push_param, change)
    }

    pub(crate) fn push_modulation(
        &mut self,
        modulation: Timed<ParamModulation>,
    ) -> Result<(), PushError<Timed<ParamModulation>>> {
        each!(self, push_modulation, modulation)
    }

    pub(crate) fn clear_input(&mut self) {
        each!(self, clear_input);
    }

    pub(crate) fn has_pending_values(&mut self) -> bool {
        each!(self, has_pending_values)
    }

    pub(crate) fn reset(&mut self) {
        each!(self, reset);
    }

    pub(crate) fn keep_events(&mut self) {
        each!(self, keep_events);
    }

    pub(crate) fn take_late_failure(&mut self) -> bool {
        each!(self, take_late_failure)
    }

    pub(crate) fn counts(&self) -> ProcessorCounts {
        each!(self, counts)
    }

    pub(crate) fn end_notes(&mut self) {
        each!(self, end_notes);
    }

    pub(crate) fn has_news(&mut self) -> bool {
        each!(self, has_news)
    }

    pub(crate) fn process(
        &mut self,
        block: Process<'_, '_, '_, F>,
        deadline: Instant,
        out: &mut Output,
    ) -> Result<ProcessStatus, ProcessError> {
        match self {
            AnyProcessor::Own(processor) => P::process::<F>(processor, block, deadline, out),
            AnyProcessor::Single(Converted { processor, buffers }) => buffers
                .play(block, |block| {
                    P::process::<f32>(processor, block, deadline, out)
                }),
            AnyProcessor::Double(Converted { processor, buffers }) => buffers
                .play(block, |block| {
                    P::process::<f64>(processor, block, deadline, out)
                }),
        }
    }
}

/// Room for one block of the plugin's ports in `G`, made with the activation.
pub(crate) struct Buffers<G: Float> {
    inputs: Box<[G]>,
    outputs: Box<[G]>,
}

impl<G: Float> Buffers<G> {
    fn new(setup: &Setup) -> Buffers<G> {
        let frames = setup.max_block.get();
        let room = |ports: &[Option<tutti_buffers::ChannelMap>]| {
            let channels: usize = ports
                .iter()
                .flatten()
                .map(|map| map.channels().count())
                .sum();
            vec![G::ZERO; channels * frames].into_boxed_slice()
        };
        Buffers {
            inputs: room(setup.layout.inputs()),
            outputs: room(setup.layout.outputs()),
        }
    }

    /// `play` with `block` in `G`: its inputs converted, and afterwards what was played back
    /// into its outputs. It allocates nothing. Whether the buffers are the ports' is the
    /// processor's to say, as for a block that is not converted.
    fn play<F: Float>(
        &mut self,
        block: Process<'_, '_, '_, F>,
        play: impl FnOnce(Process<'_, '_, '_, G>) -> Result<ProcessStatus, ProcessError>,
    ) -> Result<ProcessStatus, ProcessError> {
        let too_large = || {
            ProcessError::new(
                ErrorKind::InvalidInput,
                "process: the block's buffers are larger than the plugin's ports",
            )
        };
        let mut inputs = ArrayVec::<Planes<'_, G>, MOST_PORTS>::new();
        let mut room = &mut *self.inputs;
        for port in block.audio_in {
            let (channels, frames) = (port.channels(), port.frames().get());
            let (into, rest) = room
                .split_at_mut_checked(channels.count() * frames)
                .ok_or_else(too_large)?;
            room = rest;
            for (plane, into) in port.iter().zip(into.chunks_exact_mut(frames.max(1))) {
                convert(plane, into).expect("as long as the plane");
            }
            let view = Planes::new(into, channels).map_err(|_| too_large())?;
            inputs.try_push(view).map_err(|_| too_large())?;
        }
        let mut outputs = ArrayVec::<PlanesMut<'_, G>, MOST_PORTS>::new();
        let mut room = &mut *self.outputs;
        for port in block.audio_out.iter() {
            let channels = port.channels();
            let (into, rest) = room
                .split_at_mut_checked(channels.count() * port.frames().get())
                .ok_or_else(too_large)?;
            room = rest;
            let view = PlanesMut::new(into, channels).map_err(|_| too_large())?;
            outputs.try_push(view).map_err(|_| too_large())?;
        }
        let mut lent = Process::new(block.frames);
        lent.steady_time = block.steady_time;
        lent.transport = block.transport;
        lent.audio_in = &inputs;
        lent.audio_out = &mut outputs;
        let played = play(lent)?;
        for (port, from) in block.audio_out.iter_mut().zip(&outputs) {
            for (into, plane) in port.iter_mut().zip(from.as_planes().iter()) {
                convert(plane, into).expect("as long as the plane");
            }
        }
        Ok(played)
    }
}

/// An activation for the slot's samples, and for the other width where the plugin does not play
/// those.
pub(crate) struct Activating<P: Instance, F: Float> {
    asked: Asked<P, F>,
    setup: Setup,
}

enum Asked<P: Instance, F: Float> {
    Own(P::Activating<F>),
    /// With why the slot's own type was `Unsupported`.
    Single(P::Activating<f32>, Option<Error>),
    Double(P::Activating<f64>, Option<Error>),
}

/// What an activation answers.
pub(crate) type Activated<P, F> =
    Result<(<P as Instance>::Control, AnyProcessor<P, F>), Failed<Option<P>>>;

impl<P: Instance, F: Float> Activating<P, F> {
    pub(crate) fn new(plugin: P, setup: Setup) -> Activating<P, F> {
        Activating {
            asked: Asked::Own(plugin.activate::<F>(setup.clone())),
            setup,
        }
    }
}

impl<P: Instance, F: Float> Future for Activating<P, F> {
    type Output = Activated<P, F>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Activated<P, F>> {
        let this = &mut *self;
        loop {
            let answer = match &mut this.asked {
                Asked::Own(reply) => match ready!(Pin::new(reply).poll(cx)) {
                    Ok((control, processor)) => Ok((control, AnyProcessor::Own(processor))),
                    Err(failed) => {
                        let (plugin, error) = failed.into_parts();
                        match plugin {
                            Some(plugin) if error.kind() == ErrorKind::Unsupported => {
                                let setup = this.setup.clone();
                                let first = Some(error);
                                this.asked = match F::WIDTH {
                                    FloatWidth::F32 => {
                                        Asked::Double(plugin.activate::<f64>(setup), first)
                                    }
                                    FloatWidth::F64 => {
                                        Asked::Single(plugin.activate::<f32>(setup), first)
                                    }
                                };
                                continue;
                            }
                            plugin => Err(Failed::new(plugin, error)),
                        }
                    }
                },
                Asked::Single(reply, first) => {
                    let answer = ready!(Pin::new(reply).poll(cx));
                    answer
                        .map(|(control, processor)| {
                            let buffers = Buffers::new(&this.setup);
                            let converted = Converted { processor, buffers };
                            (control, AnyProcessor::Single(converted))
                        })
                        .map_err(|failed| told(failed, first))
                }
                Asked::Double(reply, first) => {
                    let answer = ready!(Pin::new(reply).poll(cx));
                    answer
                        .map(|(control, processor)| {
                            let buffers = Buffers::new(&this.setup);
                            let converted = Converted { processor, buffers };
                            (control, AnyProcessor::Double(converted))
                        })
                        .map_err(|failed| told(failed, first))
                }
            };
            return Poll::Ready(answer);
        }
    }
}

/// What is told when neither type would do: where the second try failed on the sample type too,
/// why the first did.
fn told<P>(failed: Failed<Option<P>>, first: &mut Option<Error>) -> Failed<Option<P>> {
    let (plugin, error) = failed.into_parts();
    let error = match first.take() {
        Some(first) if error.kind() == ErrorKind::Unsupported => first,
        _ => error,
    };
    Failed::new(plugin, error)
}

/// A deactivation, whichever width the processor has.
pub(crate) enum Deactivating<P: Instance, F: Float> {
    Own(P::Deactivating<F>),
    /// The buffers stay for a deactivation that fails and gives the processor back.
    Single(P::Deactivating<f32>, Option<Buffers<f32>>),
    Double(P::Deactivating<f64>, Option<Buffers<f64>>),
}

/// What a deactivation answers.
pub(crate) type Deactivation<P, F> =
    Result<Deactivated<P>, Failed<Option<(<P as Instance>::Control, AnyProcessor<P, F>)>>>;

impl<P: Instance, F: Float> Deactivating<P, F> {
    pub(crate) fn new(control: P::Control, processor: AnyProcessor<P, F>) -> Deactivating<P, F> {
        match processor {
            AnyProcessor::Own(processor) => {
                Deactivating::Own(P::deactivate::<F>(control, processor))
            }
            AnyProcessor::Single(Converted { processor, buffers }) => {
                Deactivating::Single(P::deactivate::<f32>(control, processor), Some(buffers))
            }
            AnyProcessor::Double(Converted { processor, buffers }) => {
                Deactivating::Double(P::deactivate::<f64>(control, processor), Some(buffers))
            }
        }
    }
}

/// `answer` with the processor it gives back as `wrap` makes it.
fn gave_back<P: Instance, F: Float, G: Float>(
    answer: crate::Deactivation<P, G>,
    wrap: impl FnOnce(P::Processor<G>) -> AnyProcessor<P, F>,
) -> Deactivation<P, F> {
    answer.map_err(|failed| {
        let (both, error) = failed.into_parts();
        Failed::new(
            both.map(|(control, processor)| (control, wrap(processor))),
            error,
        )
    })
}

impl<P: Instance, F: Float> Future for Deactivating<P, F> {
    type Output = Deactivation<P, F>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Deactivation<P, F>> {
        const ONCE: &str = "polled again after its answer";
        Poll::Ready(match &mut *self {
            Deactivating::Own(reply) => {
                gave_back(ready!(Pin::new(reply).poll(cx)), AnyProcessor::Own)
            }
            Deactivating::Single(reply, buffers) => {
                let answer = ready!(Pin::new(reply).poll(cx));
                let buffers = buffers.take().expect(ONCE);
                gave_back(answer, |processor| {
                    AnyProcessor::Single(Converted { processor, buffers })
                })
            }
            Deactivating::Double(reply, buffers) => {
                let answer = ready!(Pin::new(reply).poll(cx));
                let buffers = buffers.take().expect(ONCE);
                gave_back(answer, |processor| {
                    AnyProcessor::Double(Converted { processor, buffers })
                })
            }
        })
    }
}
