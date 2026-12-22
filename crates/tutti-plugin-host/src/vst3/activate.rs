use std::num::NonZeroU32;
use tutti_buffers::Float;

use tutti_plugin_types::{Activation, Direction, Error, Layout, Ports, ProcessMode, Setup};
use tutti_vst3::{
    Active, BlockCapacity, ChangeCapacity, Direction as Wire, EventCapacity, Inactive, MediaType,
    Plugin as Binding, ProcessMode as Mode, ProcessSetup, SetUp,
};

use crate::activate::Activated;
use crate::controller::ControllerBinding;
use crate::convert::EVENT_BYTES;
use crate::error_map;
use crate::vst3::process::Audio;
use crate::{Closed, Deactivated, Failed, Plugin};

/// The parameters whose changes one block carries, which `Capacity` has no field for.
pub(crate) const PARAM_QUEUES: usize = 128;

/// Activates the plugin for `F`: the plugin is set up for `F`, the buses are switched on or off, and it is activated.
pub(crate) fn activate<F: Float>(
    plugin: Binding<Inactive>,
    ports: &Ports,
    setup: &Setup,
) -> Result<Activated<F>, Failed<Plugin>> {
    let process = ProcessSetup::new(setup.max_block, setup.rate).with_mode(match setup.mode {
        ProcessMode::Realtime => Mode::Realtime,
        ProcessMode::Offline => Mode::Offline,
    });
    let mut set_up = plugin.configure::<F>(process).map_err(|failed| {
        let (plugin, error) = failed.into_parts();
        Failed::new(
            Plugin::Vst3(plugin),
            error_map::vst3("activate: the plugin was not set up", error),
        )
    })?;
    if let Err(error) = switch(&mut set_up, ports, &setup.layout) {
        return Err(Failed::new(inactive(set_up), error));
    }
    let (input, output) = (input_capacity(setup), output_capacity(setup));
    let (active, processor) = match set_up.activate(input, output) {
        Ok(halves) => halves,
        Err(failed) => {
            let (plugin, error) = failed.into_parts();
            return Err(Failed::new(
                inactive(plugin),
                error_map::vst3("activate: the plugin was not activated", error),
            ));
        }
    };
    let latency = match active.latency() {
        Ok(latency) => latency,
        Err(error) => {
            drop(processor);
            return Err(Failed::new(
                undo(active),
                error_map::vst3("activate: the plugin's latency could not be read", error),
            ));
        }
    };
    let tail = active.tail();
    let activation = Activation::new(latency, tail, ports.clone(), setup.layout.clone()).expect(
        "the layout was checked against these ports before activation, so it has one entry per audio port",
    );
    Ok(Activated {
        controller: Box::new(active),
        processor: Box::new(Audio::new(processor, setup)),
        activation,
    })
}

/// What one block can carry to the plugin, as the app's [`Capacity`](tutti_plugin_types::Capacity) says.
fn input_capacity(setup: &Setup) -> BlockCapacity {
    block_capacity(setup.capacity.events, setup.capacity.points)
}

/// What one block can carry from the plugin, as the app's [`Capacity`](tutti_plugin_types::Capacity) says.
pub(crate) fn output_capacity(setup: &Setup) -> BlockCapacity {
    block_capacity(setup.capacity.out_events, setup.capacity.out_points)
}

fn block_capacity(events: NonZeroU32, points: NonZeroU32) -> BlockCapacity {
    let size = |n: NonZeroU32| usize::try_from(n.get()).unwrap_or(usize::MAX);
    BlockCapacity {
        events: EventCapacity::new(size(events), EVENT_BYTES),
        changes: ChangeCapacity::new(PARAM_QUEUES, size(points)),
    }
}

/// A plugin that was set up and not activated, back as the inactive plugin a [`Plugin`] holds.
fn inactive(plugin: Binding<SetUp>) -> Plugin {
    Plugin::Vst3(plugin.into_inactive())
}

/// The plugin deactivated again after an activation the layer did not finish.
fn undo(active: Binding<Active>) -> Plugin {
    match active.deactivate() {
        Ok(deactivated) => {
            // The activation's own error is what the caller gets.
            if let Some(error) = &deactivated.refused {
                tracing::debug!(
                    %error,
                    "the plugin refused setActive(false) while its activation was undone"
                );
            }
            inactive(deactivated.plugin)
        }
        Err(_) => unreachable!(
            "deactivation is busy only for a thread that forgot an audio-thread guard, and the layer forgets none"
        ),
    }
}

impl ControllerBinding for Binding<Active> {
    /// A plugin that refuses `setActive(false)` is deactivated all the same, and its refusal is beside the plugin.
    fn deactivate(self: Box<Self>) -> Result<Deactivated, Failed<Box<dyn ControllerBinding>>> {
        match (*self).deactivate() {
            Ok(deactivated) => Ok(Deactivated {
                plugin: Plugin::Vst3(deactivated.plugin.into_inactive()),
                refused: deactivated
                    .refused
                    .map(|e| error_map::vst3("deactivate: the plugin refused setActive(false)", e)),
            }),
            Err(failed) => {
                let (plugin, error) = failed.into_parts();
                Err(Failed::new(
                    Box::new(plugin),
                    error_map::vst3("deactivate: the plugin was not deactivated", error),
                ))
            }
        }
    }

    fn close(self: Box<Self>) -> Result<Closed, Failed<Box<dyn ControllerBinding>>> {
        match (*self).close() {
            Ok(closed) => Ok(Closed::vst3(closed)),
            Err(failed) => {
                let (plugin, error) = failed.into_parts();
                Err(Failed::new(
                    Box::new(plugin),
                    error_map::vst3("close: the plugin was not closed", error),
                ))
            }
        }
    }

    fn as_vst3(&mut self) -> Option<&mut Binding<Active>> {
        Some(self)
    }
}

/// Switches each audio bus on or off as the layout says and every event bus on.
fn switch(plugin: &mut Binding<SetUp>, ports: &Ports, layout: &Layout) -> Result<(), Error> {
    for (direction, wire, entries) in [
        (Direction::Input, Wire::Input, layout.inputs()),
        (Direction::Output, Wire::Output, layout.outputs()),
    ] {
        for (index, entry) in entries.iter().enumerate() {
            let done = if entry.is_some() {
                plugin.activate_bus(MediaType::Audio, wire, index)
            } else {
                plugin.deactivate_bus(MediaType::Audio, wire, index)
            };
            done.map_err(|e| {
                error_map::vst3(
                    format!("activate: audio {direction} bus {index} could not be switched"),
                    e,
                )
            })?;
        }
    }
    for (direction, wire, count) in [
        (Direction::Input, Wire::Input, ports.event_inputs.len()),
        (Direction::Output, Wire::Output, ports.event_outputs.len()),
    ] {
        for index in 0..count {
            plugin
                .activate_bus(MediaType::Event, wire, index)
                .map_err(|e| {
                    error_map::vst3(
                        format!("activate: event {direction} bus {index} could not be switched"),
                        e,
                    )
                })?;
        }
    }
    Ok(())
}
