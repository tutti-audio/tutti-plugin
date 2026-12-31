use std::future::{Ready, ready};
use std::task::{Context, Poll};
use std::time::Instant;

use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_plugin_host::{Controller, Plugin, Processor};
use tutti_plugin_types::{
    Accepts, Activation, Error, Event, Failed, Output, ParamChange, ParamId, ParamInfo,
    ParamModulation, PresetLocation, Process, ProcessError, ProcessStatus, PushError, Reply,
    Report, Setup, State, StatePurpose, TrackInfo, ValueMark,
};
use tutti_units::Normalized;

use super::{Activated, Deactivation, Instance, sealed};

impl sealed::Sealed for Plugin {}

impl Instance for Plugin {
    type Controller = Controller;
    type Processor<F: Float> = Processor<F>;
    type Control = Controller;
    type Activating<F: Float> = Ready<Activated<Self, F>>;
    type Deactivating<F: Float> = Ready<Deactivation<Self, F>>;

    const NEEDS_NOTIFIER: bool = true;

    fn params(&mut self) -> Reply<Vec<Result<ParamInfo, Error>>> {
        Reply::ready(Plugin::params(self))
    }

    fn left_over(&mut self) -> Option<Report> {
        self.try_next_report()
    }

    fn restore_inactive(&mut self, state: &State) -> Reply<()> {
        Reply::ready(Plugin::restore(self, state, StatePurpose::Project))
    }

    fn activate<F: Float>(self, setup: Setup) -> Self::Activating<F> {
        ready(Plugin::activate::<F>(self, setup).map_err(|failed| failed.map(Some)))
    }

    fn controller(control: &mut Controller) -> &mut Controller {
        control
    }

    fn poll_report(control: &mut Controller, _: &mut Context<'_>) -> Poll<Report> {
        control.try_next_report().map_or(Poll::Pending, Poll::Ready)
    }

    fn read_values(control: &mut Controller) -> Result<ValueMark, Error> {
        control.read_values()
    }

    fn set(control: &mut Controller, id: ParamId, value: Normalized) -> Result<(), Error> {
        control.set(id, value)
    }

    fn save(control: &mut Controller) -> Reply<State> {
        Reply::ready(control.save(StatePurpose::Project))
    }

    fn restore(control: &mut Controller, state: &State) -> Reply<Vec<(ParamId, Error)>> {
        Reply::ready(control.restore(state, StatePurpose::Project))
    }

    fn load_preset(
        control: &mut Controller,
        location: PresetLocation,
        key: Option<&str>,
    ) -> Reply<()> {
        Reply::ready(control.load_preset(location, key))
    }

    fn set_bypass(control: &mut Controller, is_bypassed: bool) -> Reply<()> {
        Reply::ready(control.set_bypass(is_bypassed))
    }

    fn set_track(control: &mut Controller, track: &TrackInfo) -> Reply<()> {
        Reply::ready(control.set_track(track))
    }

    fn bypass_param(control: &Controller) -> Option<ParamId> {
        control.bypass_param()
    }

    fn activation(control: &Controller) -> &Activation {
        control.activation()
    }

    fn deactivate<F: Float>(control: Controller, processor: Processor<F>) -> Self::Deactivating<F> {
        ready(control.deactivate(processor).map_err(|failed| {
            let (both, error) = failed.into_parts();
            Failed::new(Some(both), error)
        }))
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
        // A plugin that cannot be reset says so again at its next block.
        let _ = processor.reset();
    }

    fn process<F: Float>(
        processor: &mut Processor<F>,
        block: Process<'_, '_, '_, F>,
        _: Instant,
        out: &mut Output,
    ) -> Result<ProcessStatus, ProcessError> {
        // A block on this thread cannot be cut short.
        processor.process(block, out)
    }

    fn has_news<F: Float>(processor: &mut Processor<F>) -> bool {
        processor.take_for_controller()
    }
}
