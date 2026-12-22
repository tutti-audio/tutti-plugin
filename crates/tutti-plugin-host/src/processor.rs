use std::fmt;
use std::marker::PhantomData;

use flush_denormals::with_no_denormals;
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
/// [`process`](Self::process) and [`reset`](Self::reset) are the audio thread's: they never allocate, free, lock or
/// wait, and they run the plugin with denormals flushed to zero ([`flush_denormals::with_no_denormals`]), whatever
/// the caller's thread is set to, and put the caller's mode back. They are refused on the thread that loaded the
/// plugin.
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
    /// The panics counted before this activation: CLAP counts them over the plugin's life.
    panics_before: u64,
    width: PhantomData<fn() -> F>,
}

/// The counts of a [`Processor`], from [`Processor::counts`]: cumulative, never reset on read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProcessorCounts {
    /// Blocks [`Processor::process`] returned an error for.
    pub blocks_lost: Losses,
    /// Events and parameter points the plugin wrote that did not fit the activation's lists
    /// ([`Capacity`](tutti_plugin_types::Capacity)) or that the format does not allow.
    pub events_lost: Losses,
    /// Panics caught on the audio side and stopped: of the host's wake, when the plugin raised it from a block.
    pub panics: u64,
}

impl<F: Float> Processor<F> {
    #[cfg_attr(
        not(any(feature = "clap", feature = "vst3")),
        allow(dead_code, reason = "no format is on, so no activation makes one")
    )]
    pub(crate) fn new(binding: Binding<F>, instance: InstanceId) -> Processor<F> {
        let (blocks_lost, blocks_lost_read) = tutti_rt_metrics::counter::<Losses>();
        let panics_before = binding_counts(&binding).1;
        Processor {
            panics_before,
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
        let binding = &mut *self.binding;
        let result: Result<usize, ProcessError> = with_no_denormals(move || match binding {
            #[cfg(feature = "clap")]
            Binding::Clap(audio) => audio.process(block),
            #[cfg(feature = "vst3")]
            Binding::Vst3(audio, _) => audio.process(block),
            #[cfg(not(any(feature = "clap", feature = "vst3")))]
            Binding::None(never, _) => match *never {},
        });
        match result {
            Ok(written) => {
                out.drop_written(written);
                Ok(())
            }
            Err(error) => {
                self.blocks_lost.add(Losses::refused(1));
                Err(error)
            }
        }
    }

    /// Clears the plugin's audio state (its tails and delay lines): CLAP's `reset`; VST 3 stops processing, which the
    /// next block starts again.
    ///
    /// # Errors
    ///
    /// Nothing was cleared. A refused reset is not a lost block and is not counted.
    ///
    /// - [`ErrorKind::Gone`](crate::ErrorKind::Gone): the activation has ended (the controller was dropped).
    /// - [`ErrorKind::MainThread`](crate::ErrorKind::MainThread): this is the plugin's own main thread.
    /// - [`ErrorKind::Refused`](crate::ErrorKind::Refused): a VST 3 plugin would not stop processing.
    #[cfg_attr(
        not(any(feature = "clap", feature = "vst3")),
        allow(
            unreachable_code,
            unused_variables,
            reason = "no format is on, so no processor exists"
        )
    )]
    pub fn reset(&mut self) -> Result<(), ProcessError> {
        let binding = &mut *self.binding;
        with_no_denormals(move || match binding {
            #[cfg(feature = "clap")]
            Binding::Clap(audio) => audio.reset(),
            #[cfg(feature = "vst3")]
            Binding::Vst3(audio, _) => audio.reset(),
            #[cfg(not(any(feature = "clap", feature = "vst3")))]
            Binding::None(never, _) => match *never {},
        })
    }

    /// The counts of this processor, readable on the thread that holds it.
    #[must_use]
    pub fn counts(&self) -> ProcessorCounts {
        let (events_lost, panics) = binding_counts(&self.binding);
        ProcessorCounts {
            blocks_lost: self.blocks_lost_read.get(),
            events_lost,
            panics: panics.saturating_sub(self.panics_before),
        }
    }
}

/// What the binding counted: the events it lost and the panics it caught, on the audio side.
fn binding_counts<F: Float>(binding: &Binding<F>) -> (Losses, u64) {
    match binding {
        #[cfg(feature = "clap")]
        Binding::Clap(audio) => audio.counts(),
        #[cfg(feature = "vst3")]
        Binding::Vst3(audio, _) => audio.counts(),
        #[cfg(not(any(feature = "clap", feature = "vst3")))]
        Binding::None(never, _) => match *never {},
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
