use std::fmt;
use std::marker::PhantomData;

use tutti_buffers::Float;
use tutti_plugin_types::InstanceId;
use tutti_rt_metrics::{Counter, CounterWriter};
use tutti_units::Losses;

use crate::process::ProcessError;
use crate::{Output, Process};

/// The binding's audio-thread half of one activation, with what the layer keeps for it.
pub(crate) enum Binding<F: Float> {
    #[cfg(feature = "clap")]
    Clap(crate::clap::Audio<F>),
    #[cfg(feature = "vst3")]
    Vst3(crate::vst3::Audio, PhantomData<F>),
    #[cfg(not(any(feature = "clap", feature = "vst3")))]
    #[allow(dead_code, reason = "never made: it names `F` when no format does")]
    None(std::convert::Infallible, PhantomData<F>),
}

/// The audio-thread half of an activated plugin, for samples of type `F`.
///
/// [`Plugin::activate`](crate::Plugin::activate) makes it with its [`Controller`](crate::Controller). The width is the
/// type: a plugin that cannot take `F` is not activated for it.
///
/// [`process`](Self::process) is the audio thread's: it never allocates, frees, locks or waits, and it is refused on
/// the thread that loaded the plugin.
///
/// The controller takes it back by value at [`deactivate`](crate::Controller::deactivate) and
/// [`close`](crate::Controller::close): a block cannot be running when the plugin is deactivated, because the only thing
/// that runs one is given up first.
///
/// It is `Send`, so it moves to the audio callback, and it holds nothing of the app's: drop it on a control thread,
/// after the audio callback has stopped.
pub struct Processor<F: Float> {
    /// Boxed so that a [`Processor`] moves and is handed back at a small size.
    binding: Box<Binding<F>>,
    instance: InstanceId,
    blocks_lost: CounterWriter<Losses>,
    blocks_lost_read: Counter<Losses>,
    width: PhantomData<fn() -> F>,
}

/// The counts of a [`Processor`], from [`Processor::counts`]: cumulative, never reset on read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProcessorCounts {
    /// Blocks [`Processor::process`] returned an error for.
    pub blocks_lost: Losses,
}

impl<F: Float> Processor<F> {
    #[cfg_attr(
        not(any(feature = "clap", feature = "vst3")),
        allow(dead_code, reason = "no format is on, so no activation makes one")
    )]
    pub(crate) fn new(binding: Binding<F>, instance: InstanceId) -> Processor<F> {
        let (blocks_lost, blocks_lost_read) = tutti_rt_metrics::counter::<Losses>();
        Processor {
            binding: Box::new(binding),
            instance,
            blocks_lost,
            blocks_lost_read,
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

    /// Runs one block through the plugin. The first block starts processing.
    ///
    /// # Errors
    ///
    /// The caller writes silence to the outputs, and the block is counted
    /// ([`blocks_lost`](ProcessorCounts::blocks_lost)).
    ///
    /// - [`ErrorKind::Gone`](crate::ErrorKind::Gone): the activation has ended (the controller was dropped).
    /// - [`ErrorKind::MainThread`](crate::ErrorKind::MainThread): this is the plugin's own main thread.
    /// - [`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput): the block is longer than the largest block, has
    ///   another number of views than the active ports, or a view that does not hold its port's channels and the
    ///   block's frames. The plugin is not called.
    /// - [`ErrorKind::Refused`](crate::ErrorKind::Refused): the plugin failed the block, or would not start processing.
    #[cfg_attr(
        not(any(feature = "clap", feature = "vst3")),
        allow(
            unreachable_code,
            unused_variables,
            reason = "no format is on, so no processor exists"
        )
    )]
    pub fn process(
        &mut self,
        block: Process<'_, '_, '_, F>,
        out: &mut Output,
    ) -> Result<(), ProcessError> {
        let _ = out;
        let result: Result<(), ProcessError> = match &mut *self.binding {
            #[cfg(feature = "clap")]
            Binding::Clap(audio) => audio.process(block),
            #[cfg(feature = "vst3")]
            Binding::Vst3(audio, _) => audio.process(block),
            #[cfg(not(any(feature = "clap", feature = "vst3")))]
            Binding::None(never, _) => match *never {},
        };
        if result.is_err() {
            self.blocks_lost.add(Losses::refused(1));
        }
        result
    }

    /// The counts of this processor, readable on the thread that holds it.
    #[must_use]
    pub fn counts(&self) -> ProcessorCounts {
        ProcessorCounts {
            blocks_lost: self.blocks_lost_read.get(),
        }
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
