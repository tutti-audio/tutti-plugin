//! The two hostings a slot can have its plugin in, as one set of calls.

use std::future::Future;
use std::task::{Context, Poll};

use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_plugin_db::PluginId;
use tutti_plugin_types::ProcessorCounts;
use tutti_plugin_types::{
    Accepts, Activation, Deactivated, Error, Event, Exit, Failed, Output, ParamChange, ParamId,
    ParamInfo, ParamModulation, Ports, PresetLocation, Process, ProcessError, ProcessStatus,
    PushError, Reply, Report, Setup, State, TrackInfo, ValueMark,
};
use tutti_units::Normalized;

mod sealed {
    pub trait Sealed {}
}

/// What an activation answers. A failure gives the plugin back, if it is still there.
pub type Activated<I, F> =
    Result<(<I as Instance>::Control, <I as Instance>::Processor<F>), Failed<Option<I>>>;

/// What a deactivation answers. A failure gives both halves back, if they are still there.
pub type Deactivation<I, F> = Result<
    Deactivated<I>,
    Failed<Option<(<I as Instance>::Control, <I as Instance>::Processor<F>)>>,
>;

/// A loaded plugin that a [`PluginSlot`](crate::PluginSlot) can take.
///
/// It is implemented for `tutti_plugin_host::Plugin`, a plugin in this process, and for
/// `(tutti_plugin_client::Plugin, tutti_plugin_client::Reports)`, one in a server, which is what
/// `Server::load` answers with. It cannot be implemented elsewhere.
pub trait Instance: sealed::Sealed + Sized + 'static {
    /// The main-thread half of the plugin while it is active.
    type Controller;
    /// The audio-thread half.
    type Processor<F: Float>: Send;

    /// What a load of one answers with, which [`PluginSlot::load`](crate::PluginSlot::load)
    /// takes.
    type Loaded: 'static;

    /// What the slot keeps on the main thread while it is active.
    #[doc(hidden)]
    type Control;
    #[doc(hidden)]
    type Activating<F: Float>: Future<Output = Activated<Self, F>> + Unpin;
    #[doc(hidden)]
    type Deactivating<F: Float>: Future<Output = Deactivation<Self, F>> + Unpin;

    /// The plugin that was loaded, and its ports.
    #[doc(hidden)]
    fn take_loaded(loaded: Self::Loaded) -> (Self, Result<Ports, Error>);
    /// Which plugin it is, its format with it.
    #[doc(hidden)]
    fn plugin_id(&self) -> PluginId;
    #[doc(hidden)]
    fn restore_inactive(&mut self, state: &State) -> Reply<Vec<(ParamId, Error)>>;
    /// What the deactivation left to read, where it stays with the plugin.
    #[doc(hidden)]
    fn left_over(&mut self) -> Option<Report>;
    #[doc(hidden)]
    fn activate<F: Float>(self, setup: Setup) -> Self::Activating<F>;

    #[doc(hidden)]
    fn controller(control: &mut Self::Control) -> &mut Self::Controller;
    /// How the server it is in ended, once it has. It can be known before the report says so.
    #[doc(hidden)]
    fn server_exit(control: &Self::Control) -> Option<Exit>;
    #[doc(hidden)]
    fn has_open_editor(control: &mut Self::Control) -> bool;
    #[doc(hidden)]
    fn poll_report(control: &mut Self::Control, cx: &mut Context<'_>) -> Poll<Report>;
    /// The parameters, as the plugin describes them now.
    #[doc(hidden)]
    fn params(control: &mut Self::Control) -> Reply<Vec<Result<ParamInfo, Error>>>;
    #[doc(hidden)]
    fn read_values(control: &mut Self::Control) -> Result<ValueMark, Error>;
    #[doc(hidden)]
    fn set(control: &mut Self::Control, id: ParamId, value: Normalized) -> Result<(), Error>;
    #[doc(hidden)]
    fn save(control: &mut Self::Control) -> Reply<State>;
    #[doc(hidden)]
    fn restore(control: &mut Self::Control, state: &State) -> Reply<Vec<(ParamId, Error)>>;
    #[doc(hidden)]
    fn load_preset(
        control: &mut Self::Control,
        location: PresetLocation,
        key: Option<&str>,
    ) -> Reply<()>;
    #[doc(hidden)]
    fn set_bypass(control: &mut Self::Control, is_bypassed: bool) -> Reply<()>;
    #[doc(hidden)]
    fn set_track(control: &mut Self::Control, track: &TrackInfo) -> Reply<()>;
    #[doc(hidden)]
    fn bypass_param(control: &Self::Control) -> Option<ParamId>;
    #[doc(hidden)]
    fn activation(control: &Self::Control) -> &Activation;
    #[doc(hidden)]
    fn deactivate<F: Float>(
        control: Self::Control,
        processor: Self::Processor<F>,
    ) -> Self::Deactivating<F>;

    #[doc(hidden)]
    fn accepts<F: Float>(processor: &Self::Processor<F>) -> &Accepts;
    #[doc(hidden)]
    fn push_event<'a, F: Float>(
        processor: &mut Self::Processor<F>,
        event: Timed<Event<'a>>,
    ) -> Result<(), PushError<Timed<Event<'a>>>>;
    #[doc(hidden)]
    fn push_param<F: Float>(
        processor: &mut Self::Processor<F>,
        change: Timed<ParamChange>,
    ) -> Result<(), PushError<Timed<ParamChange>>>;
    #[doc(hidden)]
    fn push_modulation<F: Float>(
        processor: &mut Self::Processor<F>,
        modulation: Timed<ParamModulation>,
    ) -> Result<(), PushError<Timed<ParamModulation>>>;
    #[doc(hidden)]
    fn clear_input<F: Float>(processor: &mut Self::Processor<F>);
    #[doc(hidden)]
    fn has_pending_values<F: Float>(processor: &mut Self::Processor<F>) -> bool;
    #[doc(hidden)]
    fn reset<F: Float>(processor: &mut Self::Processor<F>);
    /// Says that the events of a block the plugin is not given are pushed again.
    #[doc(hidden)]
    fn keep_events<F: Float>(processor: &mut Self::Processor<F>);
    /// Whether a block failed after its deadline, since the last call.
    #[doc(hidden)]
    fn take_late_failure<F: Float>(processor: &mut Self::Processor<F>) -> bool;
    #[doc(hidden)]
    fn counts<F: Float>(processor: &Self::Processor<F>) -> ProcessorCounts;
    #[doc(hidden)]
    fn end_notes<F: Float>(processor: &mut Self::Processor<F>);
    #[doc(hidden)]
    fn process<F: Float>(
        processor: &mut Self::Processor<F>,
        block: Process<'_, '_, '_, F>,
        deadline: std::time::Instant,
        out: &mut Output,
    ) -> Result<ProcessStatus, ProcessError>;
    /// Whether the last block left something for the main thread that nothing else tells of.
    #[doc(hidden)]
    fn has_news<F: Float>(processor: &mut Self::Processor<F>) -> bool;
}

#[cfg(any(
    feature = "clap",
    feature = "vst3",
    all(feature = "au", target_os = "macos")
))]
mod in_process;
#[cfg(feature = "server")]
mod server;
#[cfg(feature = "server")]
pub use server::WithReports;
