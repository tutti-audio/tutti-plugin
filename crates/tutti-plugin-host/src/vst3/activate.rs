use tutti_buffers::Float;
use tutti_plugin_types::{
    Activation, Direction, Error, ErrorKind, InstanceId, Layout, Ports, ProcessMode, Setup,
};
use tutti_vst3::{
    Active, ChangeCapacity, Direction as Wire, EventCapacity, Inactive, MediaType,
    Plugin as Binding, ProcessMode as Mode, ProcessSetup, SetUp,
};

use crate::activate::Activated;
use crate::controller::Binding as ControllerBinding;
use crate::convert::EVENT_BYTES;
use crate::error_map;
use crate::processor::Binding as ProcessorBinding;
use crate::{Failed, Plugin};

/// The parameters whose changes one block carries, which `Capacity` has no field for.
const PARAM_QUEUES: usize = 128;

/// Activates the plugin for `F`: the arrangements are checked, the plugin is set up for `F`, the buses are switched on or
/// off, and it is activated.
pub(crate) fn activate<F: Float>(
    mut plugin: Binding<Inactive>,
    ports: &Ports,
    setup: &Setup,
) -> Result<Activated, Failed<Plugin>> {
    if let Err(error) = arrange(&mut plugin, ports, &setup.layout) {
        return Err(Failed::new(Plugin::from_vst3(plugin), error));
    }
    let process = ProcessSetup::new(setup.max_block, setup.rate).with_mode(match setup.mode {
        ProcessMode::Realtime => Mode::Realtime,
        ProcessMode::Offline => Mode::Offline,
    });
    let mut set_up = plugin.configure::<F>(process).map_err(|failed| {
        let (plugin, error) = failed.into_parts();
        Failed::new(
            Plugin::from_vst3(plugin),
            error_map::vst3("activate: the plugin was not set up", error),
        )
    })?;
    if let Err(error) = switch(&mut set_up, ports, &setup.layout) {
        return Err(Failed::new(inactive(set_up), error));
    }
    let events = EventCapacity::new(
        usize::try_from(setup.capacity.events.get()).unwrap_or(usize::MAX),
        EVENT_BYTES,
    );
    let changes = ChangeCapacity::new(
        PARAM_QUEUES,
        usize::try_from(setup.capacity.points.get()).unwrap_or(usize::MAX),
    );
    let (active, processor) = match set_up.activate(events, changes) {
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
        controller: ControllerBinding::Vst3(active),
        processor: ProcessorBinding::Vst3(processor),
        activation,
    })
}

/// A plugin that was set up and not activated, back as the inactive plugin a [`Plugin`] holds.
fn inactive(plugin: Binding<SetUp>) -> Plugin {
    Plugin::from_vst3(plugin.into_inactive())
}

/// The plugin deactivated again after an activation the layer did not finish.
fn undo(active: Binding<Active>) -> Plugin {
    match active.deactivate() {
        Ok(plugin) => inactive(plugin),
        Err(_) => unreachable!(
            "deactivation is busy only for a thread that forgot an audio-thread guard, and the layer forgets none"
        ),
    }
}

/// Deactivates the plugin, back to inactive. A plugin that refuses `setActive(false)` is deactivated all the same, and
/// the refusal is reported as one event.
pub(crate) fn deactivate(
    plugin: Binding<Active>,
    instance: InstanceId,
) -> Result<Binding<Inactive>, Failed<Binding<Active>>> {
    let before = plugin.counts().deactivate_refusals;
    match plugin.deactivate() {
        Ok(plugin) => {
            let refused = plugin.counts().deactivate_refusals.saturating_sub(before);
            if refused > 0 {
                tracing::warn!(
                    instance = instance.0,
                    call = "deactivate",
                    refused,
                    "the plugin refused setActive(false) and is deactivated all the same"
                );
            }
            Ok(plugin.into_inactive())
        }
        Err(failed) => {
            let (plugin, error) = failed.into_parts();
            Err(Failed::new(
                plugin,
                error_map::vst3("deactivate: the plugin was not deactivated", error),
            ))
        }
    }
}

/// Closes the plugin without waiting.
pub(crate) fn close(plugin: Binding<Active>) -> Result<(), Failed<Binding<Active>>> {
    plugin.close().map_err(|failed| {
        let (plugin, error) = failed.into_parts();
        Failed::new(
            plugin,
            error_map::vst3("close: the plugin was not closed", error),
        )
    })
}

/// The arrangements the layout asks of the buses: the ones the plugin declares.
fn arrange(_plugin: &mut Binding<Inactive>, ports: &Ports, layout: &Layout) -> Result<(), Error> {
    for (direction, declared) in [
        (Direction::Input, &ports.audio_inputs),
        (Direction::Output, &ports.audio_outputs),
    ] {
        for (index, port) in declared.iter().enumerate() {
            if let Some(asked) = layout.get(direction, index)
                && *asked != port.channels
            {
                return Err(Error::new(
                    ErrorKind::Refused,
                    format!(
                        "activate: audio {direction} bus {index} is asked for {asked:?} and the plugin declares {:?}",
                        port.channels
                    ),
                ));
            }
        }
    }
    Ok(())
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
