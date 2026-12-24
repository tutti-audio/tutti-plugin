//! Activating an Audio Unit.

use std::any::Any;
use std::num::NonZeroU32;

use tutti_au::{Plugin, State};
use tutti_buffers::Float;
use tutti_plugin_types::{
    Activation, Error, ErrorKind, Failed, MAX_SYSEX_BYTES, Ports, ProcessMode, Setup,
};
use tutti_units::{Latency, SampleRate, Samples, Tail};

use crate::activate::Activated;
use crate::au::process::{AuProcessorBinding, sysex_packets};
use crate::au::{AuPlugin, error_map, notices, param_io, ports};
use crate::format::Loaded;
use crate::input::BlockInput;
use crate::processor::ProcessorBinding;

pub(crate) fn activate<F: Float>(
    mut plugin: AuPlugin,
    ports: &Ports,
    setup: &Setup,
) -> Result<Activated<F>, Failed<Loaded>> {
    ports::enable(&plugin.unit, &setup.layout);
    plugin
        .unit
        .set_rendering_offline(setup.mode == ProcessMode::Offline);
    let table = plugin.table();
    let AuPlugin { unit, about } = plugin;
    let (unit, processor) = match unit.activate(setup.rate, setup.max_block) {
        Ok(halves) => halves,
        Err(failed) => {
            let (unit, error) = failed.into_parts();
            let plugin = AuPlugin { unit, about };
            return Err(Failed::new(
                Loaded::Au(plugin),
                error_map::au("activate: the plugin was not activated", error),
            ));
        }
    };
    let mut plugin = AuPlugin { unit, about };
    let raised = notices::take_raised(&mut plugin).during_activation();
    let activation = Activation::new(
        latency(&plugin.unit, setup.rate),
        tail(&plugin.unit, setup.rate),
        ports.clone(),
        setup.layout.clone(),
    )
    .expect("the layout was checked against these ports before activation, so it has one entry per audio port");
    let accepts = table.accepts();
    let (controller, sender, params) = param_io::split(plugin, table, setup.rate);
    let binding: Box<dyn ProcessorBinding<f32>> = Box::new(AuProcessorBinding::new(
        processor,
        params,
        input_events(setup),
        ports.event_outputs.len(),
        setup,
    ));
    let binding: Box<dyn Any> = Box::new(binding);
    let processor = match binding.downcast::<Box<dyn ProcessorBinding<F>>>() {
        Ok(processor) => *processor,
        // Apple's interface has 32-bit samples alone.
        Err(_) => {
            let plugin = controller.into_plugin().with_unit(|unit| unit.deactivate());
            return Err(Failed::new(
                Loaded::Au(plugin),
                Error::new(
                    ErrorKind::Unsupported,
                    "activate: an Audio Unit processes 32-bit samples only",
                ),
            ));
        }
    };
    Ok(Activated {
        controller: Box::new(controller),
        sender,
        processor,
        input: BlockInput::new(
            setup,
            &ports::note_ports(&ports.event_inputs),
            accepts,
            usize::MAX,
        ),
        activation,
        raised,
    })
}

/// The packets and values of a block: what the app pushes, the notes a reset stops, and the System Exclusive messages,
/// whose packets have six bytes.
fn input_events(setup: &Setup) -> usize {
    let room = |n: NonZeroU32| usize::try_from(n.get()).unwrap_or(usize::MAX);
    let capacity = setup.capacity;
    [
        room(capacity.events),
        room(capacity.param_changes),
        room(capacity.notes),
        sysex_packets(MAX_SYSEX_BYTES),
    ]
    .into_iter()
    .fold(0, usize::saturating_add)
}

fn latency<S: State>(unit: &Plugin<S>, rate: SampleRate) -> Latency {
    Latency::new(unit.latency().to_samples(rate)).unwrap_or(Latency::ZERO)
}

pub(crate) fn tail<S: State>(unit: &Plugin<S>, rate: SampleRate) -> Tail {
    let time = unit.tail_time();
    if time.get() == f64::INFINITY {
        return Tail::Unbounded;
    }
    match time.to_samples(rate) {
        Samples::ZERO => Tail::None,
        frames => Tail::Finite(frames),
    }
}
