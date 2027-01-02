use tutti_buffers::{Float, FloatWidth};
use tutti_clap::{
    AudioPortFlags, Direction as Wire, EventCapacity, Inactive, Plugin as Binding, RenderMode,
    SampleSize,
};
use tutti_plugin_types::MAX_SYSEX_BYTES;
use tutti_plugin_types::{
    Activation, Direction, Error, ErrorKind, Failed, Layout, Ports, ProcessMode, Setup,
};
use tutti_units::{Latency, Samples, Tail};

use crate::activate::Activated;
use crate::clap::error_map;
use crate::clap::notices::take_raised;
use crate::clap::param_io;
use crate::clap::ports::note_ports;
use crate::clap::process::ClapProcessorBinding;
use crate::format::Loaded;
use crate::input::BlockInput;

/// Activates the plugin for `F`: the plugin is told the render mode, the layout is applied, the
/// plugin is activated (the smallest block is always 1) and what it reports is read.
pub(crate) fn activate<F: Float>(
    mut plugin: Binding<Inactive>,
    ports: &Ports,
    setup: &Setup,
) -> Result<Activated<F>, Failed<Loaded>> {
    if let Err(error) =
        render(&mut plugin, setup.mode).and_then(|()| switch::<F>(&mut plugin, &setup.layout))
    {
        return Err(Failed::new(Loaded::Clap(plugin), error));
    }
    let events = input_events(setup);
    let note_ports = note_ports(&mut plugin, &ports.event_inputs);
    let params = param_io::table(&mut plugin);
    let slots = params.slots();
    let (mut active, processor) = match plugin.activate::<F>(
        setup.sample_rate,
        Samples::new(1),
        setup.max_block,
        EventCapacity::new(events, MAX_SYSEX_BYTES),
    ) {
        Ok(halves) => halves,
        Err(failed) => {
            let (plugin, error) = failed.into_parts();
            return Err(Failed::new(
                Loaded::Clap(plugin),
                error_map::clap("activate: the plugin was not activated", error),
            ));
        }
    };
    let raised = take_raised(&mut active).during_activation();
    let latency = active.latency().map_or(Latency::ZERO, |view| view.get());
    let tail = active.tail().map_or(Tail::None, |view| view.get());
    let activation = Activation::new(latency, tail, ports.clone(), setup.layout.clone()).expect(
        "the layout was checked against these ports before activation, so it has one entry per audio port",
    );
    let (main, sender, params) = params.split(active);
    let audio = ClapProcessorBinding::new(processor, params, events, setup);
    Ok(Activated {
        controller: Box::new(main),
        sender,
        processor: Box::new(audio),
        // CLAP's one list changes any number of parameters.
        input: BlockInput::new(setup, &note_ports, slots, usize::MAX),
        activation,
        raised,
    })
}

/// The most events one block's input list carries: every pushed event, every parameter change,
/// modulation and value (which share [`Capacity::param_changes`](crate::Capacity::param_changes)),
/// the Note Offs that [`Capacity::notes`](crate::Capacity::notes) keeps room for, and a note-off
/// for every note a reset stopped.
fn input_events(setup: &Setup) -> usize {
    let capacity = setup.capacity;
    [
        capacity.events,
        capacity.param_changes,
        capacity.notes,
        capacity.notes,
    ]
    .into_iter()
    .map(|n| usize::try_from(n.get()).unwrap_or(usize::MAX))
    .fold(0, usize::saturating_add)
}

/// Tells a plugin with `clap.render` how it is processed. The plugin keeps the mode, so every
/// activation says it.
fn render(plugin: &mut Binding<Inactive>, mode: ProcessMode) -> Result<(), Error> {
    let Some(view) = plugin.render() else {
        return Ok(());
    };
    // `ext/render.h`: such a plugin (a proxy to a hardware device, say) has to process in real time.
    if mode == ProcessMode::Offline && view.has_hard_realtime_requirement() {
        return Err(Error::new(
            ErrorKind::Refused,
            "activate: the plugin must be processed in real time",
        ));
    }
    let requested = match mode {
        ProcessMode::Realtime => RenderMode::Realtime,
        ProcessMode::Offline => RenderMode::Offline,
    };
    view.set(requested).map_err(|e| {
        error_map::clap(
            format!("activate: the render mode {requested} was not applied"),
            e,
        )
    })
}

fn layout_entries(layout: &Layout, direction: Direction) -> &[Option<tutti_buffers::ChannelMap>] {
    match direction {
        Direction::Input => layout.inputs(),
        Direction::Output => layout.outputs(),
    }
}

/// Switches each audio port on or off, with the sample size the plugin will be given. A plugin with
/// no `audio-ports-activation` has every port on, and cannot switch one off.
fn switch<F: Float>(plugin: &mut Binding<Inactive>, layout: &Layout) -> Result<(), Error> {
    let size = match F::WIDTH {
        FloatWidth::F32 => SampleSize::F32,
        FloatWidth::F64 => SampleSize::F64,
    };
    if plugin.audio_ports_activation().is_none() {
        return match first_off(layout) {
            None => Ok(()),
            Some((direction, index)) => Err(Error::new(
                ErrorKind::Unsupported,
                format!(
                    "activate: the plugin cannot switch audio {direction} port {index} off, it has no port activation"
                ),
            )),
        };
    }
    // Before a port is switched with this sample size: a plugin may refuse the switch for it,
    // and what it cannot do is the sample size.
    if size == SampleSize::F64 {
        takes_f64(plugin, layout)?;
    }
    let Some(view) = plugin.audio_ports_activation() else {
        return Ok(());
    };
    for (direction, wire) in [
        (Direction::Input, Wire::Input),
        (Direction::Output, Wire::Output),
    ] {
        for (index, entry) in layout_entries(layout, direction).iter().enumerate() {
            let at = u32::try_from(index).unwrap_or(u32::MAX);
            view.set_active(wire, at, entry.is_some(), size)
                .map_err(|e| {
                    error_map::clap(
                        format!("activate: audio {direction} port {index} could not be switched"),
                        e,
                    )
                })?;
        }
    }
    Ok(())
}

/// Every port the layout has on takes 64-bit samples.
fn takes_f64(plugin: &mut Binding<Inactive>, layout: &Layout) -> Result<(), Error> {
    let Some(view) = plugin.audio_ports() else {
        return Ok(());
    };
    for (direction, wire) in [
        (Direction::Input, Wire::Input),
        (Direction::Output, Wire::Output),
    ] {
        let entries = layout_entries(layout, direction);
        for (index, (entry, port)) in entries.iter().zip(view.ports(wire)).enumerate() {
            let port = port.map_err(|e| {
                error_map::clap(
                    format!("activate: audio {direction} port {index} could not be read"),
                    e,
                )
            })?;
            if entry.is_some() && !port.flags.contains(AudioPortFlags::SUPPORTS_64BITS) {
                return Err(Error::new(
                    ErrorKind::Unsupported,
                    format!("activate: audio {direction} port {index} does not take 64-bit audio"),
                ));
            }
        }
    }
    Ok(())
}

/// The first port the layout leaves inactive.
fn first_off(layout: &Layout) -> Option<(Direction, usize)> {
    [Direction::Input, Direction::Output]
        .into_iter()
        .find_map(|direction| {
            layout_entries(layout, direction)
                .iter()
                .position(Option::is_none)
                .map(|index| (direction, index))
        })
}
