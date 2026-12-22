use tutti_buffers::{Float, FloatWidth};
use tutti_clap::{
    Active, AudioPortFlags, Direction as Wire, EventCapacity, Inactive, Plugin as Binding,
    SampleSize,
};
use tutti_plugin_types::{Activation, Direction, Error, ErrorKind, Layout, Ports, Setup};
use tutti_units::{Latency, Samples, Tail};

use crate::activate::Activated;
use crate::controller::Binding as ControllerBinding;
use crate::convert::EVENT_BYTES;
use crate::error_map;
use crate::processor::Binding as ProcessorBinding;
use crate::{Failed, Plugin};

/// Activates the plugin for `F`: the layout is applied, the plugin is activated (the smallest block is always 1) and
/// what it reports is read.
pub(crate) fn activate<F: Float>(
    mut plugin: Binding<Inactive>,
    ports: &Ports,
    setup: &Setup,
) -> Result<Activated, Failed<Plugin>> {
    if let Err(error) = apply::<F>(&mut plugin, ports, &setup.layout) {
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
    Ok(Activated {
        controller: ControllerBinding::Clap(active),
        processor: ProcessorBinding::Clap(processor),
        activation,
    })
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

/// What a plugin takes of the layout before it is activated: the width on every active port, then each port switched on
/// or off. A port's channels are the ones the plugin declares.
fn apply<F: Float>(
    plugin: &mut Binding<Inactive>,
    ports: &Ports,
    layout: &Layout,
) -> Result<(), Error> {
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
                        "activate: audio {direction} port {index} is asked for {asked:?} and the plugin declares {:?}",
                        port.channels
                    ),
                ));
            }
        }
    }
    if F::WIDTH == FloatWidth::F64 {
        for (direction, wire) in [
            (Direction::Input, Wire::Input),
            (Direction::Output, Wire::Output),
        ] {
            for (index, entry) in layout_entries(layout, direction).iter().enumerate() {
                if entry.is_some() {
                    takes_f64(plugin, direction, wire, index)?;
                }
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

/// An active port takes 64-bit audio only when the plugin flags it.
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
