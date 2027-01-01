use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Instant;

use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_plugin_client::futures_core::Stream;
use tutti_plugin_client::{Activate, Controller, Deactivate, Plugin, Processor, Reports};
use tutti_plugin_db::PluginId;
use tutti_plugin_types::{
    Accepts, Activation, Error, ErrorKind, Event, Failed, Output, ParamChange, ParamId,
    ParamModulation, PresetLocation, Process, ProcessError, ProcessStatus, PushError, Reply,
    Report, Setup, State, StatePurpose, TrackInfo, ValueMark,
};
use tutti_rt_notify::{Notifier, Notifiers};
use tutti_units::Normalized;

use super::{Activated, Deactivation, Instance, sealed};
use crate::{PluginSlot, SavedSlot};

/// A server's answer, joined to the plugin's stream of reports, which stays with the plugin
/// through its activations.
#[doc(hidden)]
#[derive(Debug)]
pub struct WithReports<R: Future, T> {
    reply: R,
    reports: Option<Reports>,
    join: fn(R::Output, Reports) -> T,
}

impl<R: Future + Unpin, T> Future for WithReports<R, T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let answer = ready!(Pin::new(&mut self.reply).poll(cx));
        let reports = self.reports.take().expect("polled again after its answer");
        Poll::Ready((self.join)(answer, reports))
    }
}

fn activated<F: Float>(
    answer: Result<(Controller, Processor<F>), Failed<Option<Plugin>>>,
    reports: Reports,
) -> Activated<(Plugin, Reports), F> {
    match answer {
        Ok((controller, processor)) => Ok(((controller, reports), processor)),
        Err(failed) => {
            let (plugin, error) = failed.into_parts();
            Err(Failed::new(plugin.map(|plugin| (plugin, reports)), error))
        }
    }
}

type Halves<F> = ((Controller, Reports), Processor<F>);
/// What the client's own deactivation answers.
type ClientDeactivation<F> =
    Result<tutti_plugin_types::Deactivated<Plugin>, Failed<Option<(Controller, Processor<F>)>>>;

#[expect(
    clippy::result_large_err,
    reason = "both halves come back with the error"
)]
fn deactivated<F: Float>(
    answer: ClientDeactivation<F>,
    reports: Reports,
) -> Deactivation<(Plugin, Reports), F> {
    match answer {
        Ok(deactivated) => Ok(deactivated.map(|plugin| (plugin, reports))),
        Err(failed) => {
            let (both, error) = failed.into_parts();
            let both: Option<Halves<F>> =
                both.map(|(controller, processor)| ((controller, reports), processor));
            Err(Failed::new(both, error))
        }
    }
}

impl sealed::Sealed for (Plugin, Reports) {}

impl Instance for (Plugin, Reports) {
    type Controller = Controller;
    type Processor<F: Float> = Processor<F>;
    type Control = (Controller, Reports);
    type Activating<F: Float> = WithReports<Activate<F>, Activated<Self, F>>;
    type Deactivating<F: Float> = WithReports<Deactivate<F>, Deactivation<Self, F>>;

    fn plugin_id(&self) -> PluginId {
        self.0.plugin_id()
    }

    fn left_over(&mut self) -> Option<Report> {
        // The stream goes on beside the plugin.
        None
    }

    fn restore_inactive(&mut self, state: &State) -> Reply<Vec<(ParamId, Error)>> {
        self.0.restore(state, StatePurpose::Project)
    }

    fn activate<F: Float>(self, setup: Setup) -> Self::Activating<F> {
        WithReports {
            reply: self.0.activate::<F>(setup),
            reports: Some(self.1),
            join: activated::<F>,
        }
    }

    fn controller(control: &mut Self::Control) -> &mut Controller {
        &mut control.0
    }

    fn poll_report(control: &mut Self::Control, cx: &mut Context<'_>) -> Poll<Report> {
        match ready!(Pin::new(&mut control.1).poll_next(cx)) {
            Some(report) => Poll::Ready(report),
            None => Poll::Pending,
        }
    }

    fn read_values(control: &mut Self::Control) -> Result<ValueMark, Error> {
        control.0.read_values()
    }

    fn set(control: &mut Self::Control, id: ParamId, value: Normalized) -> Result<(), Error> {
        control.0.set(id, value).map(drop)
    }

    fn save(control: &mut Self::Control) -> Reply<State> {
        control.0.save(StatePurpose::Project)
    }

    fn restore(control: &mut Self::Control, state: &State) -> Reply<Vec<(ParamId, Error)>> {
        control.0.restore(state, StatePurpose::Project)
    }

    fn load_preset(
        control: &mut Self::Control,
        location: PresetLocation,
        key: Option<&str>,
    ) -> Reply<()> {
        control.0.load_preset(location, key)
    }

    fn set_bypass(control: &mut Self::Control, is_bypassed: bool) -> Reply<()> {
        control.0.set_bypass(is_bypassed)
    }

    fn set_track(control: &mut Self::Control, track: &TrackInfo) -> Reply<()> {
        control.0.set_track(track)
    }

    fn bypass_param(control: &Self::Control) -> Option<ParamId> {
        control.0.bypass_param()
    }

    fn activation(control: &Self::Control) -> &Activation {
        control.0.activation()
    }

    fn deactivate<F: Float>(
        control: Self::Control,
        processor: Processor<F>,
    ) -> Self::Deactivating<F> {
        WithReports {
            reply: control.0.deactivate(processor),
            reports: Some(control.1),
            join: deactivated::<F>,
        }
    }

    fn accepts<F: Float>(processor: &Processor<F>) -> &Accepts {
        processor.accepts()
    }

    fn push_event<'a, F: Float>(
        processor: &mut Processor<F>,
        event: Timed<Event<'a>>,
    ) -> Result<(), PushError<Timed<Event<'a>>>> {
        processor.push_event(event)
    }

    fn push_param<F: Float>(
        processor: &mut Processor<F>,
        change: Timed<ParamChange>,
    ) -> Result<(), PushError<Timed<ParamChange>>> {
        processor.push_param(change)
    }

    fn push_modulation<F: Float>(
        processor: &mut Processor<F>,
        modulation: Timed<ParamModulation>,
    ) -> Result<(), PushError<Timed<ParamModulation>>> {
        processor.push_modulation(modulation)
    }

    fn has_pending_values<F: Float>(processor: &mut Processor<F>) -> bool {
        processor.has_pending_values()
    }

    fn reset<F: Float>(processor: &mut Processor<F>) {
        processor.reset();
    }

    fn process<F: Float>(
        processor: &mut Processor<F>,
        block: Process<'_, '_, '_, F>,
        deadline: Instant,
        out: &mut Output,
    ) -> Result<ProcessStatus, ProcessError> {
        let Process {
            frames,
            steady_time,
            transport,
            audio_in,
            audio_out,
            ..
        } = block;
        let mut sent = Process::new(frames);
        sent.steady_time = steady_time;
        sent.transport = transport;
        sent.audio_in = audio_in;
        processor.send(sent)?;
        processor
            .recv_deadline(deadline, audio_out, out)?
            .ok_or_else(|| ProcessError::new(ErrorKind::Malformed, "the answer has no status"))
    }

    fn has_news<F: Float>(_: &mut Processor<F>) -> bool {
        // The server sends what it has to say, and the reports wake whoever waits for them.
        false
    }
}

impl<F: Float> PluginSlot<(Plugin, Reports), F> {
    /// An empty slot for a plugin in a server, with no parameters and no ports until the first
    /// [`install`](Self::install).
    #[must_use]
    pub fn new(setup: Setup) -> Self {
        Self::with_saved(SavedSlot::default(), setup)
    }

    /// An empty slot with the ports and knobs it was saved with. They can be used before a plugin
    /// is there, and without one.
    #[must_use]
    pub fn from_saved(saved: SavedSlot, setup: Setup) -> Self {
        Self::with_saved(saved, setup)
    }

    /// The notifier that the slot's blocks wake
    /// [`poll_next_event`](Self::poll_next_event) by, for what no report of the server's tells:
    /// a knob that a block could not give. Every call returns the one of the first.
    pub fn notifier(&mut self, notifiers: &Notifiers) -> Notifier {
        match self.slot.notifier.get() {
            Some(notifier) => notifier.clone(),
            None => self.listen(notifiers),
        }
    }
}
