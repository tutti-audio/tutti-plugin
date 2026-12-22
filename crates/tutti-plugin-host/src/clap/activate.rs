use tutti_buffers::{Float, FloatWidth};
use tutti_clap::{
    Active, AudioPortFlags, Direction as Wire, EventCapacity, Inactive, Plugin as Binding,
    RenderMode, SampleSize,
};
use tutti_plugin_types::{
    Activation, Direction, Error, ErrorKind, Layout, Ports, ProcessMode, Setup,
};
use tutti_units::{Latency, Samples, Tail};

use crate::activate::Activated;
use crate::clap::Audio;
use crate::controller::Binding as ControllerBinding;
use crate::convert::EVENT_BYTES;
use crate::error_map;
use crate::processor::Binding as ProcessorBinding;
use crate::{Failed, Plugin};

/// Activates the plugin for `F`: the plugin is told the render mode, the layout is applied, the plugin is activated
/// (the smallest block is always 1) and what it reports is read.
pub(crate) fn activate<F: Float>(
    mut plugin: Binding<Inactive>,
    ports: &Ports,
    setup: &Setup,
) -> Result<Activated<F>, Failed<Plugin>> {
    if let Err(error) =
        render(&mut plugin, setup.mode).and_then(|()| apply::<F>(&mut plugin, ports, &setup.layout))
    {
        return Err(Failed::new(Plugin::from_clap(plugin), error));
    }
    let events = EventCapacity::new(
        usize::try_from(setup.capacity.events.get()).unwrap_or(usize::MAX),
        EVENT_BYTES,
    );
    let (mut active, processor) =
        match plugin.activate(setup.rate, Samples::new(1), setup.max_block, events) {
            Ok(halves) => halves,
            Err(failed) => {
                let (plugin, error) = failed.into_parts();
                return Err(Failed::new(
                    Plugin::from_clap(plugin),
                    error_map::clap("activate: the plugin was not activated", error),
                ));
            }
        };
    let latency = active.latency().map_or(Latency::ZERO, |view| view.get());
    let tail = active.tail().map_or(Tail::None, |view| view.get());
    let activation = Activation::new(latency, tail, ports.clone(), setup.layout.clone()).expect(
        "the layout was checked against these ports before activation, so it has one entry per audio port",
    );
    let audio = match Audio::new(processor, ports, setup) {
        Ok(audio) => audio,
        Err(error) => {
            return Err(Failed::new(
                undo(active),
                Error::new(
                    ErrorKind::OutOfMemory,
                    "activate: the port buffers could not be allocated",
                )
                .with_source(error),
            ));
        }
    };
    Ok(Activated {
        controller: ControllerBinding::Clap(active),
        processor: ProcessorBinding::Clap(audio),
        activation,
    })
}

/// The plugin deactivated again after an activation the layer did not finish. The processor is dropped, so the
/// plugin's role is free.
fn undo(active: Binding<Active>) -> Plugin {
    match active.deactivate() {
        Ok(plugin) => Plugin::from_clap(plugin),
        Err(_) => unreachable!(
            "deactivation is busy only for a thread that forgot an audio-thread guard, and the layer forgets none"
        ),
    }
}

/// Deactivates the plugin, which the layer's own typestate keeps from being busy.
pub(crate) fn deactivate(
    plugin: Binding<Active>,
) -> Result<Binding<Inactive>, Failed<Binding<Active>>> {
    plugin.deactivate().map_err(|failed| {
        let (plugin, error) = failed.into_parts();
        Failed::new(
            plugin,
            error_map::clap("deactivate: the plugin was not deactivated", error),
        )
    })
}

/// Closes the plugin without waiting.
pub(crate) fn close(plugin: Binding<Active>) -> Result<(), Failed<Binding<Active>>> {
    plugin.close().map_err(|failed| {
        let (plugin, error) = failed.into_parts();
        Failed::new(
            plugin,
            error_map::clap("close: the plugin was not closed", error),
        )
    })
}

/// Tells a plugin with `clap.render` how it is processed. The plugin keeps the mode, so every activation says it.
fn render(plugin: &mut Binding<Inactive>, mode: ProcessMode) -> Result<(), Error> {
    let Some(view) = plugin.render() else {
        return Ok(());
    };
    let wanted = match mode {
        ProcessMode::Realtime => RenderMode::Realtime,
        ProcessMode::Offline => RenderMode::Offline,
    };
    view.set(wanted).map_err(|e| {
        error_map::clap(
            format!("activate: the render mode {wanted} was not applied"),
            e,
        )
    })
}

/// What a plugin takes of the layout before it is activated: the width, then each port switched on or off.
///
/// `f64` asks every declared port, active or not: CLAP hands the plugin a buffer for each, all of one width.
fn apply<F: Float>(
    plugin: &mut Binding<Inactive>,
    ports: &Ports,
    layout: &Layout,
) -> Result<(), Error> {
    if F::WIDTH == FloatWidth::F64 {
        for (direction, wire, declared) in [
            (Direction::Input, Wire::Input, ports.audio_inputs.len()),
            (Direction::Output, Wire::Output, ports.audio_outputs.len()),
        ] {
            for index in 0..declared {
                takes_f64(plugin, direction, wire, index)?;
            }
        }
    }
    switch::<F>(plugin, layout)
}

fn layout_entries(layout: &Layout, direction: Direction) -> &[Option<tutti_buffers::ChannelMap>] {
    match direction {
        Direction::Input => layout.inputs(),
        Direction::Output => layout.outputs(),
    }
}

/// A port takes 64-bit audio only when the plugin flags it.
fn takes_f64(
    plugin: &mut Binding<Inactive>,
    direction: Direction,
    wire: Wire,
    index: usize,
) -> Result<(), Error> {
    let what = format!("audio {direction} port {index}");
    let at = u32::try_from(index).unwrap_or(u32::MAX);
    let info = plugin
        .audio_ports()
        .ok_or_else(|| {
            Error::new(
                ErrorKind::Unsupported,
                format!("activate: {what}: the plugin has no audio ports to take 64-bit audio"),
            )
        })?
        .port(at, wire)
        .map_err(|e| error_map::clap(format!("activate: {what} could not be read"), e))?;
    if info.flags.contains(AudioPortFlags::SUPPORTS_64BITS) {
        Ok(())
    } else {
        Err(Error::new(
            ErrorKind::Unsupported,
            format!("activate: the plugin does not take 64-bit audio on {what}"),
        ))
    }
}

/// Switches each audio port on or off, with the sample size the plugin will be given. A plugin with no
/// `audio-ports-activation` has every port on, and cannot switch one off.
fn switch<F: Float>(plugin: &mut Binding<Inactive>, layout: &Layout) -> Result<(), Error> {
    let size = match F::WIDTH {
        FloatWidth::F32 => SampleSize::F32,
        FloatWidth::F64 => SampleSize::F64,
    };
    let Some(view) = plugin.audio_ports_activation() else {
        return match first_off(layout) {
            None => Ok(()),
            Some((direction, index)) => Err(Error::new(
                ErrorKind::Unsupported,
                format!(
                    "activate: the plugin cannot switch audio {direction} port {index} off, it has no port activation"
                ),
            )),
        };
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
