use std::fmt;
use std::marker::PhantomData;

use tutti_plugin_types::{Activation, InstanceId};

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

/// What a controller holds, boxed so that a [`Controller`] moves at the size of a pointer.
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
    /// of them later is still reported as it was.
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

impl fmt::Debug for Controller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Controller")
            .field("instance", &self.parts.instance)
            .field("activation", &self.parts.activation)
            .finish_non_exhaustive()
    }
}
