use std::fmt;
use std::marker::PhantomData;

use tutti_buffers::Float;
use tutti_plugin_types::InstanceId;

/// The binding's audio-thread half of one activation: held here, and used by the audio path.
#[allow(
    dead_code,
    reason = "the processor holds the activation; the audio path reads the binding's half"
)]
pub(crate) enum Binding {
    #[cfg(feature = "clap")]
    Clap(tutti_clap::Processor),
    #[cfg(feature = "vst3")]
    Vst3(tutti_vst3::Processor),
}

/// The audio-thread half of an activated plugin, for samples of type `F`.
///
/// [`Plugin::activate`](crate::Plugin::activate) makes it with its [`Controller`](crate::Controller). The width is the
/// type: a plugin that cannot take `F` is not activated for it.
///
/// The controller takes it back by value at [`deactivate`](crate::Controller::deactivate) and
/// [`close`](crate::Controller::close): a block cannot be running when the plugin is deactivated, because the only thing
/// that runs one is given up first.
///
/// It is `Send`, so it moves to the audio callback, and it holds nothing of the app's: drop it on a control thread,
/// after the audio callback has stopped.
pub struct Processor<F: Float> {
    #[allow(
        dead_code,
        reason = "the processor holds the activation; the audio path reads the binding's half"
    )]
    binding: Binding,
    instance: InstanceId,
    width: PhantomData<fn() -> F>,
}

impl<F: Float> Processor<F> {
    #[cfg_attr(
        not(any(feature = "clap", feature = "vst3")),
        allow(dead_code, reason = "no format is on, so no activation makes one")
    )]
    pub(crate) fn new(binding: Binding, instance: InstanceId) -> Processor<F> {
        Processor {
            binding,
            instance,
            width: PhantomData,
        }
    }

    /// The instance this processor was made for.
    #[cfg_attr(
        not(any(feature = "clap", feature = "vst3")),
        allow(
            dead_code,
            reason = "no format is on, so no controller exists to check it"
        )
    )]
    pub(crate) fn instance(&self) -> InstanceId {
        self.instance
    }
}

impl<F: Float> fmt::Debug for Processor<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Processor")
            .field("instance", &self.instance)
            .field("width", &F::WIDTH)
            .finish_non_exhaustive()
    }
}
