use std::fmt;
use std::marker::PhantomData;

use tutti_buffers::Float;
use tutti_plugin_types::{Activation, Error, ErrorKind, InstanceId};

#[cfg(any(feature = "clap", feature = "vst3"))]
use crate::Plugin;
use crate::{Closed, Deactivated, Failed, Processor};

/// The binding's main-thread half of one activation.
pub(crate) enum Binding {
    #[cfg(feature = "clap")]
    Clap(tutti_clap::Plugin<tutti_clap::Active>),
    #[cfg(feature = "vst3")]
    Vst3(tutti_vst3::Plugin<tutti_vst3::Active>),
}

/// The main-thread half of an activated plugin.
///
/// [`Plugin::activate`](crate::Plugin::activate) makes it with its [`Processor`](crate::Processor). It is `!Send`: a
/// plugin's main-thread calls are made on the thread that loaded it, as both formats require. What the plugin reports
/// at activation (its latency, its tail ceiling, the ports and the layout it granted) is [`activation`](Self::activation),
/// which holds what was read then.
pub struct Controller {
    pub(crate) parts: Box<Parts>,
    /// A raw pointer is neither `Send` nor `Sync`, whatever format is on.
    main_thread: PhantomData<*const ()>,
}

/// What a controller holds, boxed so that a [`Controller`] moves and is handed back at the size of a pointer.
pub(crate) struct Parts {
    #[cfg_attr(
        not(any(feature = "clap", feature = "vst3")),
        allow(
            dead_code,
            reason = "no format is on, so only a format's accessor reads it"
        )
    )]
    pub(crate) binding: Binding,
    pub(crate) activation: Activation,
    pub(crate) instance: InstanceId,
}

impl Controller {
    #[cfg_attr(
        not(any(feature = "clap", feature = "vst3")),
        allow(dead_code, reason = "no format is on, so no activation makes one")
    )]
    pub(crate) fn new(
        binding: Binding,
        activation: Activation,
        instance: InstanceId,
    ) -> Controller {
        Controller {
            parts: Box::new(Parts {
                binding,
                activation,
                instance,
            }),
            main_thread: PhantomData,
        }
    }
}

impl Controller {
    /// What the plugin reported when it was activated.
    ///
    /// The latency, the tail ceiling, the ports and the layout are what the plugin said then: a plugin that changes one
    /// of them later is still reported as it was, until the app deactivates and activates it again.
    #[must_use]
    pub fn activation(&self) -> &Activation {
        &self.parts.activation
    }

    /// The name of this instance: the one [`Plugin::id`](crate::Plugin::id) gave before the activation.
    #[must_use]
    pub fn id(&self) -> InstanceId {
        self.parts.instance
    }

    /// The CLAP plugin, for what only CLAP has; `None` for a plugin of another format.
    #[cfg(feature = "clap")]
    pub fn as_clap(&mut self) -> Option<&mut tutti_clap::Plugin<tutti_clap::Active>> {
        match &mut self.parts.binding {
            Binding::Clap(plugin) => Some(plugin),
            #[cfg(feature = "vst3")]
            Binding::Vst3(_) => None,
        }
    }

    /// The VST 3 plugin, for what only VST 3 has; `None` for a plugin of another format.
    #[cfg(feature = "vst3")]
    pub fn as_vst3(&mut self) -> Option<&mut tutti_vst3::Plugin<tutti_vst3::Active>> {
        match &mut self.parts.binding {
            Binding::Vst3(plugin) => Some(plugin),
            #[cfg(feature = "clap")]
            Binding::Clap(_) => None,
        }
    }
}

#[cfg_attr(
    not(any(feature = "clap", feature = "vst3")),
    allow(
        clippy::drop_non_drop,
        reason = "no format is on, so a processor holds nothing to drop"
    )
)]
impl Controller {
    /// Whether `processor` is this activation's: the processor of another plugin is handed back.
    fn owns<F: Float>(&self, processor: &Processor<F>, call: &str) -> Result<(), Error> {
        if processor.instance() == self.parts.instance {
            Ok(())
        } else {
            Err(Error::new(
                ErrorKind::InvalidInput,
                format!("{call}: the processor belongs to another plugin"),
            ))
        }
    }

    /// Deactivates the plugin: it stops processing if it was, `setActive(false)` runs, and the plugin is inactive again,
    /// to be activated with another setup or width or closed. A restart is this and then
    /// [`Plugin::activate`](crate::Plugin::activate): neither format has a restart call, and the latency, the tail
    /// ceiling, the ports and the layout are read again by the activation.
    ///
    /// The old processor is taken by value, so no block can be running: it is dropped here, on the calling thread.
    /// A plugin that refuses `setActive(false)` (VST 3) is deactivated all the same, and the refusal is in
    /// [`Deactivated::refused`].
    ///
    /// # Errors
    ///
    /// A [`Failed`] giving the controller and the processor back, as they were:
    /// [`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput) when the processor is another plugin's,
    /// [`ErrorKind::Busy`](crate::ErrorKind::Busy) when the binding's audio-thread role is held, which the layer itself
    /// never holds. The reason says `deactivate: `.
    pub fn deactivate<F: Float>(
        self,
        old: Processor<F>,
    ) -> Result<Deactivated, Failed<(Controller, Processor<F>)>> {
        if let Err(error) = self.owns(&old, "deactivate") {
            return Err(Failed::new((self, old), error));
        }
        match self.end() {
            Ok(deactivated) => {
                drop(old);
                Ok(deactivated)
            }
            Err(failed) => Err(failed.map(|controller| (controller, old))),
        }
    }

    /// Ends the plugin: it is deactivated, destroyed and, when it was the last of its library, the library is unloaded.
    ///
    /// It never waits, and takes the old processor by value as [`deactivate`](Self::deactivate) does.
    ///
    /// # Errors
    ///
    /// A [`Failed`] giving the controller and the processor back:
    /// [`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput) when the processor is another plugin's,
    /// [`ErrorKind::Busy`](crate::ErrorKind::Busy) while another thread holds the plugin's audio-thread role. Retry
    /// later.
    pub fn close<F: Float>(
        self,
        old: Processor<F>,
    ) -> Result<Closed, Failed<(Controller, Processor<F>)>> {
        if let Err(error) = self.owns(&old, "close") {
            return Err(Failed::new((self, old), error));
        }
        match self.shut() {
            Ok(closed) => {
                drop(old);
                Ok(closed)
            }
            Err(failed) => Err(failed.map(|controller| (controller, old))),
        }
    }

    /// Deactivates the binding's plugin.
    #[cfg_attr(
        not(any(feature = "clap", feature = "vst3")),
        allow(unused_variables, reason = "no format is on, so no controller exists")
    )]
    fn end(self) -> Result<Deactivated, Failed<Controller>> {
        let Parts {
            binding,
            activation,
            instance,
        } = *self.parts;
        match binding {
            #[cfg(feature = "clap")]
            Binding::Clap(plugin) => crate::clap::deactivate(plugin)
                .map(|plugin| Deactivated {
                    plugin: Plugin::from_clap(plugin),
                    refused: None,
                })
                .map_err(|failed| {
                    failed
                        .map(|plugin| Controller::new(Binding::Clap(plugin), activation, instance))
                }),
            #[cfg(feature = "vst3")]
            Binding::Vst3(plugin) => crate::vst3::deactivate(plugin)
                .map(|(plugin, refused)| Deactivated {
                    plugin: Plugin::from_vst3(plugin),
                    refused,
                })
                .map_err(|failed| {
                    failed
                        .map(|plugin| Controller::new(Binding::Vst3(plugin), activation, instance))
                }),
        }
    }

    /// Closes the binding's plugin.
    #[cfg_attr(
        not(any(feature = "clap", feature = "vst3")),
        allow(unused_variables, reason = "no format is on, so no controller exists")
    )]
    fn shut(self) -> Result<Closed, Failed<Controller>> {
        let Parts {
            binding,
            activation,
            instance,
        } = *self.parts;
        match binding {
            #[cfg(feature = "clap")]
            Binding::Clap(plugin) => crate::clap::close(plugin).map_err(|failed| {
                failed.map(|plugin| Controller::new(Binding::Clap(plugin), activation, instance))
            }),
            #[cfg(feature = "vst3")]
            Binding::Vst3(plugin) => crate::vst3::close(plugin).map_err(|failed| {
                failed.map(|plugin| Controller::new(Binding::Vst3(plugin), activation, instance))
            }),
        }
    }
}

impl fmt::Debug for Controller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Controller")
            .field("instance", &self.parts.instance)
            .field("activation", &self.parts.activation)
            .finish_non_exhaustive()
    }
}
