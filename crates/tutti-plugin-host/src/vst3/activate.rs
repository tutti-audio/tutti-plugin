use std::num::NonZeroU32;
use tutti_buffers::Float;

use tutti_plugin_types::MAX_SYSEX_BYTES;
use tutti_plugin_types::{
    Activation, Direction, Error, Failed, Layout, MidiAccepts, PortAccepts, Ports, ProcessMode,
    Setup,
};
use tutti_vst3::{
    Active, BlockCapacity, ChangeCapacity, Direction as Wire, EventCapacity, Inactive, MediaType,
    Plugin as Binding, ProcessMode as Mode, ProcessSetup, SetUp,
};

use crate::activate::Activated;
use crate::format::Loaded;
use crate::input::{BlockInput, NotePort};
use crate::vst3::error_map;
use crate::vst3::events_in::ParamQueues;
use crate::vst3::midi_mapping::Mapping;
use crate::vst3::notices::raised;
use crate::vst3::param_io::{self, PARAM_QUEUES};
use crate::vst3::process::Vst3ProcessorBinding;

/// Activates the plugin for `F`: the plugin is set up for `F`, the buses are switched on or off,
/// and it is activated.
pub(crate) fn activate<F: Float>(
    mut plugin: Binding<Inactive>,
    ports: &Ports,
    setup: &Setup,
) -> Result<Activated<F>, Failed<Loaded>> {
    let process =
        ProcessSetup::new(setup.max_block, setup.sample_rate).with_mode(match setup.mode {
            ProcessMode::Realtime => Mode::Realtime,
            ProcessMode::Offline => Mode::Offline,
        });
    let params = param_io::table(&mut plugin);
    let slots = params.slots();
    let mapping = Mapping::new(&mut plugin, &ports.event_inputs, params.ids());
    // `ivstnoteexpression.h`: a plugin tells which expressions it supports through `INoteExpressionController`. Which
    // they are can change with a preset, so only having the interface is asked.
    let expressions = plugin.note_expressions().is_some();
    let note_ports: Vec<NotePort> = ports
        .event_inputs
        .iter()
        .zip(mapping.maps())
        .map(|(port, map)| NotePort {
            accepts: PortAccepts {
                channels: port.channels.count(),
                notes: true,
                chokes: false,
                expressions,
                // Pressure is an event of its own (`PolyPressureEvent`), not a note expression.
                pressure: true,
                midi: MidiAccepts::Mapped,
                sysex: true,
            },
            notes_as_midi: false,
            map: Some(map.clone()),
        })
        .collect();
    let mut set_up = plugin.setup_processing::<F>(process).map_err(|failed| {
        let (plugin, error) = failed.into_parts();
        Failed::new(
            Loaded::Vst3(plugin),
            error_map::vst3("activate: the plugin was not set up", error),
        )
    })?;
    if let Err(error) = switch(&mut set_up, ports, &setup.layout) {
        return Err(Failed::new(inactive(set_up), error));
    }
    let (input, output) = (input_capacity(setup), output_capacity(setup));
    let (mut active, processor) = match set_up.activate(input, output) {
        Ok(halves) => halves,
        Err(failed) => {
            let (plugin, error) = failed.into_parts();
            return Err(Failed::new(
                inactive(plugin),
                error_map::vst3("activate: the plugin was not activated", error),
            ));
        }
    };
    let notices = active.take_notices();
    // The mapping was read before the plugin was activated.
    mapping.follow(&mut active, notices.restart);
    let raised = raised(notices).during_activation();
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
    let (main, sender, params) = params.split(active, setup, tail, mapping, &ports.event_inputs);
    Ok(Activated {
        controller: Box::new(main),
        sender,
        processor: Box::new(Vst3ProcessorBinding::new(
            processor,
            params,
            input_events(setup),
            setup,
        )),
        input: BlockInput::new(setup, &note_ports, slots, PARAM_QUEUES),
        activation,
        raised,
    })
}

/// The most events one block gives the plugin: every pushed event, the Note Offs that
/// [`Capacity::notes`](crate::Capacity::notes) keeps room for, and a note-off for every note a reset
/// stopped.
fn input_events(setup: &Setup) -> usize {
    let notes = size(setup.capacity.notes);
    size(setup.capacity.events)
        .saturating_add(notes)
        .saturating_add(notes)
}

/// What one block can carry to the plugin, as the app's [`Capacity`](crate::Capacity) says. A queue
/// has room for the points that keep a value before each change.
fn input_capacity(setup: &Setup) -> BlockCapacity {
    let points = ParamQueues::most_points(size(setup.capacity.param_changes), setup.max_block);
    BlockCapacity {
        events: EventCapacity::new(input_events(setup), MAX_SYSEX_BYTES),
        changes: ChangeCapacity::new(PARAM_QUEUES, points),
    }
}

/// What one block can carry from the plugin, as the app's [`Capacity`](crate::Capacity) says.
pub(crate) fn output_capacity(setup: &Setup) -> BlockCapacity {
    let capacity = setup.capacity;
    BlockCapacity {
        events: EventCapacity::new(size(capacity.out_events), size(capacity.out_sysex_bytes)),
        changes: ChangeCapacity::new(PARAM_QUEUES, size(capacity.out_param_changes)),
    }
}

fn size(n: NonZeroU32) -> usize {
    usize::try_from(n.get()).unwrap_or(usize::MAX)
}

/// A plugin that was set up and not activated, back as the inactive plugin a
/// [`Plugin`](crate::Plugin) holds.
fn inactive(plugin: Binding<SetUp>) -> Loaded {
    Loaded::Vst3(plugin.into_inactive())
}

/// The plugin deactivated again after an activation the layer did not finish.
fn undo(active: Binding<Active>) -> Loaded {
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
