//! `Plugin::activate`: an inactive [`Plugin`] becomes a [`Controller`] and a [`Processor`].

#[cfg(any(feature = "clap", feature = "vst3"))]
use tutti_buffers::ChannelMap;
use tutti_buffers::Float;
use tutti_plugin_types::Setup;
#[cfg(any(feature = "clap", feature = "vst3"))]
use tutti_plugin_types::{Activation, Direction, Error, ErrorKind, Layout, Ports};

#[cfg(any(feature = "clap", feature = "vst3"))]
use crate::controller::Binding as ControllerBinding;
#[cfg(any(feature = "clap", feature = "vst3"))]
use crate::process::MAX_AUDIO_PORTS;
#[cfg(any(feature = "clap", feature = "vst3"))]
use crate::processor::Binding as ProcessorBinding;
use crate::{Controller, Failed, Plugin, Processor};

/// What a format's activation made: the halves and what the plugin reported.
#[cfg(any(feature = "clap", feature = "vst3"))]
pub(crate) struct Activated<F: Float> {
    pub(crate) controller: ControllerBinding,
    pub(crate) processor: ProcessorBinding<F>,
    pub(crate) activation: Activation,
}

impl Plugin {
    /// Activates the plugin for samples of type `F`: the layout in `setup` is applied (a port it gives channels the
    /// plugin does not declare is asked for them, and the answer read back; the ports it names are switched on, the
    /// others off), the plugin is told the rate, the largest block and the mode, and it is activated.
    ///
    /// The width is the type: the plugin is activated for `F` alone, and the [`Processor`] takes only `F` buffers. There is no
    /// conversion between widths.
    ///
    /// A VST 3 plugin has every event bus switched on, as a CLAP plugin has every note port: the layer routes events by
    /// port and channel, and a [`Layout`](tutti_plugin_types::Layout) holds audio ports only.
    ///
    /// # Errors
    ///
    /// A [`Failed`] giving the plugin back, still inactive, with the reason saying `activate: ` and what the layer was
    /// doing:
    ///
    /// - [`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput): the layout has other ports than the plugin declares (a [`Setup`] made for
    ///   another plugin), or the plugin refuses a block of the setup's size.
    /// - [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported): the plugin cannot take `F` on an active port (a CLAP
    ///   plugin: on any port it declares), cannot
    ///   switch a port off or cannot change its layout, declares more than 128 audio ports one way, or the format cannot
    ///   express the channels asked.
    /// - [`ErrorKind::Refused`](crate::ErrorKind::Refused): the plugin declines the channels asked of a port (it says
    ///   no, or says yes and grants others), or declines the activation itself.
    /// - Otherwise the binding's own kind: [`Malformed`](crate::ErrorKind::Malformed) for ports or buses it cannot read.
    pub fn activate<F: Float>(
        self,
        setup: Setup,
    ) -> Result<(Controller, Processor<F>), Failed<Plugin>> {
        #[cfg(any(feature = "clap", feature = "vst3"))]
        {
            let mut plugin = self;
            let instance = plugin.id();
            let ports = match plugin
                .fit(&setup)
                .and_then(|ports| plugin.negotiate(ports, &setup))
            {
                Ok(ports) => ports,
                Err(error) => return Err(Failed::new(plugin, error)),
            };
            let activated = match plugin {
                #[cfg(feature = "clap")]
                Plugin::Clap(plugin) => crate::clap::activate::<F>(plugin, &ports, &setup),
                #[cfg(feature = "vst3")]
                Plugin::Vst3(plugin) => crate::vst3::activate::<F>(plugin, &ports, &setup),
            }?;
            Ok((
                Controller::new(activated.controller, activated.activation, instance),
                Processor::new(activated.processor, instance),
            ))
        }
        #[cfg(not(any(feature = "clap", feature = "vst3")))]
        {
            let _ = setup;
            match self {}
        }
    }

    /// The plugin's ports, when `setup`'s layout has one entry for each of its audio ports.
    #[cfg(any(feature = "clap", feature = "vst3"))]
    fn fit(&mut self, setup: &Setup) -> Result<Ports, Error> {
        let ports = self.ports().map_err(|error| {
            Error::new(
                error.kind(),
                "activate: the plugin's ports could not be read",
            )
            .with_source(error)
        })?;
        for (direction, declared) in [
            (Direction::Input, ports.audio_inputs.len()),
            (Direction::Output, ports.audio_outputs.len()),
        ] {
            check_port_count(direction, declared)?;
        }
        setup.layout.check(&ports).map_err(|error| {
            Error::new(
                ErrorKind::InvalidInput,
                "activate: the layout does not fit the plugin's ports",
            )
            .with_source(error)
        })?;
        Ok(ports)
    }

    /// Asks the plugin for the channels the layout names that it does not declare now, reads its ports again, and
    /// refuses when what it grants is not what was asked. A layout that asks for nothing else asks the plugin nothing.
    #[cfg(any(feature = "clap", feature = "vst3"))]
    fn negotiate(&mut self, ports: Ports, setup: &Setup) -> Result<Ports, Error> {
        if differing(&ports, &setup.layout).next().is_none() {
            return Ok(ports);
        }
        match self {
            #[cfg(feature = "clap")]
            Plugin::Clap(plugin) => crate::clap::request_layout(plugin, &ports, &setup.layout)?,
            #[cfg(feature = "vst3")]
            Plugin::Vst3(plugin) => crate::vst3::request_layout(plugin, &ports, &setup.layout)?,
        }
        let granted = self.fit(setup)?;
        let refused = differing(&granted, &setup.layout).next();
        match refused {
            None => Ok(granted),
            Some((direction, index, asked, has)) => Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "activate: audio {direction} port {index} is asked for {asked:?} and the plugin grants {has:?}"
                ),
            )),
        }
    }
}

/// Whether a block's list of buffers holds `declared` ports of `direction`.
#[cfg(any(feature = "clap", feature = "vst3"))]
fn check_port_count(direction: Direction, declared: usize) -> Result<(), Error> {
    if declared > MAX_AUDIO_PORTS {
        return Err(Error::new(
            ErrorKind::Unsupported,
            format!(
                "activate: the plugin declares {declared} audio {direction} ports and the layer takes {MAX_AUDIO_PORTS}"
            ),
        ));
    }
    Ok(())
}

#[cfg(all(test, any(feature = "clap", feature = "vst3")))]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_with_more_ports_than_a_block_holds_is_unsupported() {
        assert!(check_port_count(Direction::Input, MAX_AUDIO_PORTS).is_ok());
        let error = check_port_count(Direction::Output, MAX_AUDIO_PORTS + 1).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert!(error.reason().starts_with("activate: "), "{error}");
    }
}

/// The active ports of the layout whose channels are not the ones the plugin declares:
/// `(direction, index, asked, declared)`.
#[cfg(any(feature = "clap", feature = "vst3"))]
pub(crate) fn differing<'a>(
    ports: &'a Ports,
    layout: &'a Layout,
) -> impl Iterator<Item = (Direction, usize, ChannelMap, ChannelMap)> + 'a {
    [
        (Direction::Input, &ports.audio_inputs),
        (Direction::Output, &ports.audio_outputs),
    ]
    .into_iter()
    .flat_map(move |(direction, declared)| {
        declared
            .iter()
            .enumerate()
            .filter_map(move |(index, port)| {
                let asked = layout.get(direction, index)?;
                (*asked != port.channels).then_some((direction, index, *asked, port.channels))
            })
    })
}
