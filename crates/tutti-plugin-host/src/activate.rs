//! `Plugin::activate`: an inactive [`Plugin`] becomes a [`Controller`] and a [`Processor`].

use tutti_buffers::Float;
use tutti_plugin_types::Setup;
#[cfg(any(feature = "clap", feature = "vst3"))]
use tutti_plugin_types::{Activation, Error, ErrorKind, Ports};

#[cfg(any(feature = "clap", feature = "vst3"))]
use crate::controller::Binding as ControllerBinding;
#[cfg(any(feature = "clap", feature = "vst3"))]
use crate::processor::Binding as ProcessorBinding;
use crate::{Controller, Failed, Plugin, Processor};

/// What a format's activation made: the halves and what the plugin reported.
#[cfg(any(feature = "clap", feature = "vst3"))]
pub(crate) struct Activated {
    pub(crate) controller: ControllerBinding,
    pub(crate) processor: ProcessorBinding,
    pub(crate) activation: Activation,
}

impl Plugin {
    /// Activates the plugin for samples of type `F`: the layout in `setup` is applied (the ports it names are switched
    /// on, the others off), the plugin is told the rate, the largest block and the mode, and it is activated.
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
    /// - [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported): the plugin cannot take `F` on an active port, or cannot switch a port off.
    /// - [`ErrorKind::Refused`](crate::ErrorKind::Refused): the plugin declines the channels asked of a port, or declines the activation itself.
    /// - Otherwise the binding's own kind: [`Malformed`](crate::ErrorKind::Malformed) for ports or buses it cannot read.
    pub fn activate<F: Float>(
        self,
        setup: Setup,
    ) -> Result<(Controller, Processor<F>), Failed<Plugin>> {
        #[cfg(any(feature = "clap", feature = "vst3"))]
        {
            let mut plugin = self;
            let instance = plugin.id();
            let ports = match plugin.fit(&setup) {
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
        setup.layout.check(&ports).map_err(|error| {
            Error::new(
                ErrorKind::InvalidInput,
                "activate: the layout does not fit the plugin's ports",
            )
            .with_source(error)
        })?;
        Ok(ports)
    }
}
