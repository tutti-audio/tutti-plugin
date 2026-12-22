use tutti_buffers::{Float, FloatWidth};
use tutti_clap::{
    Active, Direction as Wire, EventCapacity, Inactive, Plugin as Binding, RenderMode, SampleSize,
};
use tutti_plugin_types::{
    Activation, Direction, Error, ErrorKind, Layout, Ports, ProcessMode, Setup,
};
use tutti_units::{Latency, Samples, Tail};

use crate::activate::Activated;
use crate::clap::process::Audio;
use crate::controller::ControllerBinding;
use crate::convert::EVENT_BYTES;
use crate::error_map;
use crate::{Closed, Deactivated, Failed, Plugin};

/// Activates the plugin for `F`: the plugin is told the render mode, the layout is applied, the plugin is activated
/// (the smallest block is always 1) and what it reports is read.
pub(crate) fn activate<F: Float>(
    mut plugin: Binding<Inactive>,
    ports: &Ports,
    setup: &Setup,
) -> Result<Activated<F>, Failed<Plugin>> {
    if let Err(error) =
        render(&mut plugin, setup.mode).and_then(|()| switch::<F>(&mut plugin, &setup.layout))
    {
        return Err(Failed::new(Plugin::Clap(plugin), error));
    }
    let events = EventCapacity::new(
        usize::try_from(setup.capacity.events.get()).unwrap_or(usize::MAX),
        EVENT_BYTES,
    );
    let (mut active, processor) =
        match plugin.activate::<F>(setup.rate, Samples::new(1), setup.max_block, events) {
            Ok(halves) => halves,
            Err(failed) => {
                let (plugin, error) = failed.into_parts();
                return Err(Failed::new(
                    Plugin::Clap(plugin),
                    error_map::clap("activate: the plugin was not activated", error),
                ));
            }
        };
    let latency = active.latency().map_or(Latency::ZERO, |view| view.get());
    let tail = active.tail().map_or(Tail::None, |view| view.get());
    let activation = Activation::new(latency, tail, ports.clone(), setup.layout.clone()).expect(
        "the layout was checked against these ports before activation, so it has one entry per audio port",
    );
    let audio = Audio::new(processor, setup);
    Ok(Activated {
        controller: Box::new(active),
        processor: Box::new(audio),
        activation,
    })
}

impl ControllerBinding for Binding<Active> {
    /// The layer's own typestate keeps the plugin from being busy.
    fn deactivate(self: Box<Self>) -> Result<Deactivated, Failed<Box<dyn ControllerBinding>>> {
        match (*self).deactivate() {
            Ok(plugin) => Ok(Deactivated {
                plugin: Plugin::Clap(plugin),
                refused: None,
            }),
            Err(failed) => {
                let (plugin, error) = failed.into_parts();
                Err(Failed::new(
                    Box::new(plugin),
                    error_map::clap("deactivate: the plugin was not deactivated", error),
                ))
            }
        }
    }

    fn close(self: Box<Self>) -> Result<Closed, Failed<Box<dyn ControllerBinding>>> {
        match (*self).close() {
            Ok(closed) => Ok(Closed::clap(closed)),
            Err(failed) => {
                let (plugin, error) = failed.into_parts();
                Err(Failed::new(
                    Box::new(plugin),
                    error_map::clap("close: the plugin was not closed", error),
                ))
            }
        }
    }

    fn as_clap(&mut self) -> Option<&mut Binding<Active>> {
        Some(self)
    }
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

fn layout_entries(layout: &Layout, direction: Direction) -> &[Option<tutti_buffers::ChannelMap>] {
    match direction {
        Direction::Input => layout.inputs(),
        Direction::Output => layout.outputs(),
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
