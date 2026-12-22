//! What lets a case run in both hostings: the calls the shared cases make, over `tutti-plugin-host` in this process or
//! `tutti-plugin-client` to a server. Each does what its hosting does; nothing is made up for the one that differs.
//!
//! What a case calls beyond these is the in-process handle's, reached by deref, and panics for a server's plugin; the
//! cases that make such a call are listed in [`server_skips`](crate::server_skips) with why.

#![allow(
    clippy::large_enum_variant,
    reason = "a case holds one of each, and boxing would move what it tests"
)]

use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tutti_buffers::{Float, PlanesMut};
use tutti_events::Timed;
use tutti_plugin_client as client;
use tutti_plugin_db::PluginId;
use tutti_plugin_host as host;
use tutti_plugin_host::PushErrorKind;
use tutti_plugin_types::{
    Activation, Closed, ControllerCounts, Error, ErrorKind, Event, Failed, InstanceId, Notice,
    Output, ParamChange, ParamId, ParamInfo, ParamModulation, Ports, Process, ProcessorCounts,
    Setup, State,
};
use tutti_units::Normalized;

/// Only a hang runs this out.
const LIMIT: Duration = Duration::from_secs(60);

/// Where a case's plugins run.
#[derive(Debug, Clone, Copy)]
pub enum Hosting<'a> {
    /// In the contract's own process.
    InProcess,
    /// In this server.
    Server(&'a client::Server),
}

/// Waits for a server's answer.
fn answer<T>(reply: &client::Reply<T>) -> Result<T, Error> {
    reply.recv_timeout(LIMIT).map_err(Error::from)
}

/// Waits for an answer a case has no use for the failure of.
fn answered<T>(reply: &client::Reply<T>) -> T {
    answer(reply).unwrap_or_else(|e| panic!("the server did not answer: {e}"))
}

fn in_process_only() -> ! {
    panic!("this call is in process only: list the case in `server_skips` with why")
}

/// A loaded, inactive plugin.
pub(crate) enum Plugin {
    Local(host::Plugin),
    Remote(client::Plugin),
}

impl Plugin {
    pub(crate) fn load(
        hosting: Hosting<'_>,
        main: tutti_rt_main_thread::MainThreadMarker,
        path: &std::path::Path,
        id: &PluginId,
        (name, version): (&str, &str),
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Plugin, Error> {
        match hosting {
            Hosting::InProcess => {
                let mut host = host::Host::new(name, version);
                if let Some(wake) = wake {
                    host = host.with_wake(move || wake());
                }
                host::Load::new(path, id, host).run(main).map(Plugin::Local)
            }
            Hosting::Server(server) => {
                let mut host = client::Host::new(name, version);
                if let Some(wake) = wake {
                    host = host.with_wake(move || wake());
                }
                answer(&server.load(path, id, host)).map(Plugin::Remote)
            }
        }
    }

    pub(crate) fn id(&self) -> InstanceId {
        match self {
            Plugin::Local(plugin) => plugin.id(),
            Plugin::Remote(plugin) => plugin.id(),
        }
    }

    pub(crate) fn ports(&mut self) -> Result<Ports, Error> {
        match self {
            Plugin::Local(plugin) => plugin.ports(),
            Plugin::Remote(plugin) => answer(&plugin.ports()),
        }
    }

    pub(crate) fn params(&mut self) -> Result<Vec<Result<ParamInfo, Error>>, Error> {
        match self {
            Plugin::Local(plugin) => plugin.params(),
            Plugin::Remote(plugin) => answer(&plugin.params()),
        }
    }

    /// What has arrived from a server, with no call made to it.
    pub(crate) fn arrived_notices(&mut self) -> Vec<Notice> {
        match self {
            Plugin::Local(_) => panic!("a plugin in process has nothing arrive"),
            Plugin::Remote(plugin) => plugin.take_notices(),
        }
    }

    /// From a server, after a save, as [`Controller::take_notices`].
    pub(crate) fn take_notices(&mut self) -> Vec<Notice> {
        match self {
            Plugin::Local(plugin) => plugin.take_notices(),
            Plugin::Remote(plugin) => {
                answered(&plugin.save());
                plugin.take_notices()
            }
        }
    }

    pub(crate) fn activate<F: Float>(
        self,
        setup: Setup,
    ) -> Result<(Controller, Processor<F>), Failed<Plugin>> {
        match self {
            Plugin::Local(plugin) => match plugin.activate::<F>(setup) {
                Ok((controller, processor)) => {
                    Ok((Controller::Local(controller), Processor::Local(processor)))
                }
                Err(failed) => Err(failed.map(Plugin::Local)),
            },
            Plugin::Remote(plugin) => match answered(&plugin.activate::<F>(setup)) {
                Ok((controller, processor)) => {
                    Ok((Controller::Remote(controller), Processor::Remote(processor)))
                }
                Err(failed) => Err(failed.map(Plugin::Remote)),
            },
        }
    }

    pub(crate) fn close(self) -> Result<Closed, Failed<Plugin>> {
        match self {
            Plugin::Local(plugin) => plugin.close().map_err(|failed| failed.map(Plugin::Local)),
            Plugin::Remote(plugin) => Ok(answered(&plugin.close())),
        }
    }

    pub(crate) fn save(&mut self) -> Result<State, Error> {
        match self {
            Plugin::Local(plugin) => plugin.save(),
            Plugin::Remote(plugin) => answer(&plugin.save()),
        }
    }

    pub(crate) fn restore(&mut self, state: &State) -> Result<(), Error> {
        match self {
            Plugin::Local(plugin) => plugin.restore(state),
            Plugin::Remote(plugin) => answer(&plugin.restore(state)),
        }
    }
}

/// What [`Controller::deactivate`] gives back.
#[derive(Debug)]
pub(crate) struct Deactivated {
    pub(crate) plugin: Plugin,
    pub(crate) refused: Option<Error>,
    pub(crate) pending: Vec<(ParamId, Normalized)>,
    pub(crate) notices: Vec<Notice>,
}

/// An activation's main-thread half.
pub(crate) enum Controller {
    Local(host::Controller),
    Remote(client::Controller),
}

impl Controller {
    pub(crate) fn activation(&self) -> &Activation {
        match self {
            Controller::Local(controller) => controller.activation(),
            Controller::Remote(controller) => controller.activation(),
        }
    }

    pub(crate) fn set(&mut self, id: ParamId, value: Normalized) -> Result<(), Error> {
        match self {
            Controller::Local(controller) => controller.set(id, value),
            Controller::Remote(controller) => controller.set(id, value),
        }
    }

    pub(crate) fn value(&mut self, id: ParamId) -> Result<Normalized, Error> {
        match self {
            Controller::Local(controller) => controller.value(id),
            Controller::Remote(controller) => answer(&controller.value(id)),
        }
    }

    pub(crate) fn params(&mut self) -> Result<Vec<Result<ParamInfo, Error>>, Error> {
        match self {
            Controller::Local(controller) => controller.params(),
            Controller::Remote(controller) => answer(&controller.params()),
        }
    }

    pub(crate) fn value_to_text(
        &mut self,
        id: ParamId,
        value: Normalized,
    ) -> Result<String, Error> {
        match self {
            Controller::Local(controller) => controller.value_to_text(id, value),
            Controller::Remote(controller) => answer(&controller.value_to_text(id, value)),
        }
    }

    pub(crate) fn text_to_value(&mut self, id: ParamId, text: &str) -> Result<Normalized, Error> {
        match self {
            Controller::Local(controller) => controller.text_to_value(id, text),
            Controller::Remote(controller) => answer(&controller.text_to_value(id, text)),
        }
    }

    #[expect(clippy::wrong_self_convention, reason = "the hostings' name")]
    pub(crate) fn to_plain(&mut self, id: ParamId, value: Normalized) -> Result<f64, Error> {
        match self {
            Controller::Local(controller) => controller.to_plain(id, value),
            Controller::Remote(controller) => answer(&controller.to_plain(id, value)),
        }
    }

    #[expect(clippy::wrong_self_convention, reason = "the hostings' name")]
    pub(crate) fn to_normalized(&mut self, id: ParamId, plain: f64) -> Result<Normalized, Error> {
        match self {
            Controller::Local(controller) => controller.to_normalized(id, plain),
            Controller::Remote(controller) => answer(&controller.to_normalized(id, plain)),
        }
    }

    pub(crate) fn pending(&self) -> std::vec::IntoIter<(ParamId, Normalized)> {
        match self {
            Controller::Local(controller) => controller.pending().collect::<Vec<_>>(),
            Controller::Remote(controller) => controller.pending(),
        }
        .into_iter()
    }

    /// As [`Plugin::arrived_notices`].
    pub(crate) fn arrived_notices(&mut self) -> Vec<Notice> {
        match self {
            Controller::Local(_) => panic!("a plugin in process has nothing arrive"),
            Controller::Remote(controller) => controller.take_notices(),
        }
    }

    /// In process, what the plugin told the host. From a server, the same after a call that the server answers once it
    /// has taken what the blocks before it raised: a save, the one call that changes nothing.
    pub(crate) fn take_notices(&mut self) -> Vec<Notice> {
        match self {
            Controller::Local(controller) => controller.take_notices(),
            Controller::Remote(controller) => {
                answered(&controller.save());
                controller.take_notices()
            }
        }
    }

    pub(crate) fn counts(&mut self) -> ControllerCounts {
        match self {
            Controller::Local(controller) => controller.counts(),
            Controller::Remote(controller) => controller.counts(),
        }
    }

    pub(crate) fn save(&mut self) -> Result<State, Error> {
        match self {
            Controller::Local(controller) => controller.save(),
            Controller::Remote(controller) => answer(&controller.save()),
        }
    }

    pub(crate) fn restore(&mut self, state: &State) -> Result<Vec<(ParamId, Error)>, Error> {
        match self {
            Controller::Local(controller) => controller.restore(state),
            Controller::Remote(controller) => answer(&controller.restore(state)),
        }
    }

    // The failure gives both halves back, as the hosting's own does.
    #[allow(clippy::result_large_err)]
    pub(crate) fn deactivate<F: Float>(
        self,
        processor: Processor<F>,
    ) -> Result<Deactivated, Failed<(Controller, Processor<F>)>> {
        match (self, processor) {
            (Controller::Local(controller), Processor::Local(processor)) => {
                match controller.deactivate(processor) {
                    Ok(deactivated) => Ok(Deactivated {
                        plugin: Plugin::Local(deactivated.plugin),
                        refused: deactivated.refused,
                        pending: deactivated.pending,
                        notices: deactivated.notices,
                    }),
                    Err(failed) => {
                        Err(failed.map(|(c, p)| (Controller::Local(c), Processor::Local(p))))
                    }
                }
            }
            (Controller::Remote(controller), Processor::Remote(processor)) => {
                match answered(&controller.deactivate(processor)) {
                    Ok(deactivated) => Ok(Deactivated {
                        plugin: Plugin::Remote(deactivated.plugin),
                        refused: deactivated.refused,
                        pending: deactivated.pending,
                        notices: deactivated.notices,
                    }),
                    Err(failed) => {
                        Err(failed.map(|(c, p)| (Controller::Remote(c), Processor::Remote(p))))
                    }
                }
            }
            _ => panic!("a case has one hosting"),
        }
    }

    // The failure gives both halves back, as the hosting's own does.
    #[allow(clippy::result_large_err)]
    pub(crate) fn close<F: Float>(
        self,
        processor: Processor<F>,
    ) -> Result<Closed, Failed<(Controller, Processor<F>)>> {
        match (self, processor) {
            (Controller::Local(controller), Processor::Local(processor)) => controller
                .close(processor)
                .map_err(|failed| failed.map(|(c, p)| (Controller::Local(c), Processor::Local(p)))),
            (Controller::Remote(controller), Processor::Remote(processor)) => {
                answered(&controller.close(processor)).map_err(|failed| {
                    failed.map(|(c, p)| (Controller::Remote(c), Processor::Remote(p)))
                })
            }
            _ => panic!("a case has one hosting"),
        }
    }
}

impl fmt::Debug for Plugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Plugin::Local(plugin) => plugin.fmt(f),
            Plugin::Remote(plugin) => plugin.fmt(f),
        }
    }
}

impl fmt::Debug for Controller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Controller::Local(controller) => controller.fmt(f),
            Controller::Remote(controller) => controller.fmt(f),
        }
    }
}

/// An activation's audio-thread half.
pub(crate) enum Processor<F: Float> {
    Local(host::Processor<F>),
    Remote(client::Processor<F>),
}

impl<F: Float> fmt::Debug for Processor<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Processor::Local(processor) => processor.fmt(f),
            Processor::Remote(processor) => processor.fmt(f),
        }
    }
}

/// A refused push of either hosting.
#[derive(Debug)]
pub(crate) struct PushError<T> {
    kind: PushErrorKind,
    item: T,
}

impl<T> PushError<T> {
    pub(crate) fn kind(&self) -> PushErrorKind {
        self.kind
    }

    pub(crate) fn into_inner(self) -> T {
        self.item
    }
}

impl<T> fmt::Display for PushError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "push refused: {:?}", self.kind)
    }
}

fn local_push<T>(error: host::PushError<T>) -> PushError<T> {
    PushError {
        kind: error.kind(),
        item: error.into_inner(),
    }
}

fn remote_push<T>(error: client::PushError<T>) -> PushError<T> {
    let kind = match error.kind() {
        client::PushErrorKind::Full => PushErrorKind::Full,
        client::PushErrorKind::Unsorted => PushErrorKind::Unsorted,
        client::PushErrorKind::PastBlock => PushErrorKind::PastBlock,
        other => panic!("a refusal the contract does not know: {other:?}"),
    };
    PushError {
        kind,
        item: error.into_inner(),
    }
}

/// Why a block or a flush failed, in either hosting. Built without allocating, as the cases run `process` under the
/// allocation check.
#[derive(Debug)]
pub(crate) enum ProcessError {
    Local(host::ProcessError),
    Remote(client::ProcessError),
}

impl ProcessError {
    pub(crate) fn kind(&self) -> ErrorKind {
        match self {
            ProcessError::Local(error) => error.kind(),
            ProcessError::Remote(error) => error.kind(),
        }
    }

    pub(crate) fn reason(&self) -> &str {
        match self {
            ProcessError::Local(error) => error.reason(),
            ProcessError::Remote(error) => error.reason(),
        }
    }
}

impl fmt::Display for ProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason())
    }
}

impl std::error::Error for ProcessError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ProcessError::Local(error) => error.source(),
            ProcessError::Remote(error) => error.source(),
        }
    }
}

impl From<ProcessError> for Error {
    fn from(error: ProcessError) -> Error {
        match error {
            ProcessError::Local(error) => error.into(),
            ProcessError::Remote(error) => error.into(),
        }
    }
}

impl<F: Float> Processor<F> {
    pub(crate) fn push_event<'a>(
        &mut self,
        event: Timed<Event<'a>>,
    ) -> Result<(), PushError<Timed<Event<'a>>>> {
        match self {
            Processor::Local(processor) => processor.push_event(event).map_err(local_push),
            Processor::Remote(processor) => processor.push_event(event).map_err(remote_push),
        }
    }

    pub(crate) fn push_param(
        &mut self,
        change: Timed<ParamChange>,
    ) -> Result<(), PushError<Timed<ParamChange>>> {
        match self {
            Processor::Local(processor) => processor.push_param(change).map_err(local_push),
            Processor::Remote(processor) => processor.push_param(change).map_err(remote_push),
        }
    }

    pub(crate) fn push_modulation(
        &mut self,
        modulation: Timed<ParamModulation>,
    ) -> Result<(), PushError<Timed<ParamModulation>>> {
        match self {
            Processor::Local(processor) => {
                processor.push_modulation(modulation).map_err(local_push)
            }
            Processor::Remote(processor) => {
                processor.push_modulation(modulation).map_err(remote_push)
            }
        }
    }

    /// In process, `process`. From a server, the block sent and its answer received.
    pub(crate) fn process(
        &mut self,
        mut block: Process<'_, '_, '_, F>,
        out: &mut Output,
    ) -> Result<(), ProcessError> {
        match self {
            Processor::Local(processor) => {
                processor.process(block, out).map_err(ProcessError::Local)
            }
            Processor::Remote(processor) => {
                let _realtime = tutti_rt_scope::RealtimeScope::enter();
                out.clear();
                let audio: &mut [PlanesMut<'_, F>] = std::mem::take(&mut block.audio_out);
                processor.send(&block).map_err(ProcessError::Remote)?;
                processor
                    .recv_deadline(Instant::now() + LIMIT, audio, out)
                    .map_err(ProcessError::Remote)
            }
        }
    }

    pub(crate) fn flush(&mut self, out: &mut Output) -> Result<(), ProcessError> {
        match self {
            Processor::Local(processor) => processor.flush(out).map_err(ProcessError::Local),
            Processor::Remote(processor) => {
                let _realtime = tutti_rt_scope::RealtimeScope::enter();
                out.clear();
                processor.flush().map_err(ProcessError::Remote)?;
                processor
                    .recv_deadline(Instant::now() + LIMIT, &mut [], out)
                    .map_err(ProcessError::Remote)
            }
        }
    }

    /// From a server a reset is never refused here: it goes with the next request.
    pub(crate) fn reset(&mut self) -> Result<(), ProcessError> {
        match self {
            Processor::Local(processor) => processor.reset().map_err(ProcessError::Local),
            Processor::Remote(processor) => {
                processor.reset();
                Ok(())
            }
        }
    }

    pub(crate) fn in_gesture(&self, id: ParamId) -> bool {
        match self {
            Processor::Local(processor) => processor.in_gesture(id),
            Processor::Remote(processor) => {
                let _realtime = tutti_rt_scope::RealtimeScope::enter();
                processor.in_gesture(id)
            }
        }
    }

    pub(crate) fn counts(&self) -> ProcessorCounts {
        match self {
            Processor::Local(processor) => processor.counts(),
            Processor::Remote(processor) => processor.counts(),
        }
    }
}

impl Deref for Plugin {
    type Target = host::Plugin;

    fn deref(&self) -> &Self::Target {
        match self {
            Plugin::Local(local) => local,
            Plugin::Remote(_) => in_process_only(),
        }
    }
}

impl DerefMut for Plugin {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Plugin::Local(local) => local,
            Plugin::Remote(_) => in_process_only(),
        }
    }
}

impl Deref for Controller {
    type Target = host::Controller;

    fn deref(&self) -> &Self::Target {
        match self {
            Controller::Local(local) => local,
            Controller::Remote(_) => in_process_only(),
        }
    }
}

impl DerefMut for Controller {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Controller::Local(local) => local,
            Controller::Remote(_) => in_process_only(),
        }
    }
}

impl<F: Float> Deref for Processor<F> {
    type Target = host::Processor<F>;

    fn deref(&self) -> &Self::Target {
        match self {
            Processor::Local(local) => local,
            Processor::Remote(_) => in_process_only(),
        }
    }
}

impl<F: Float> DerefMut for Processor<F> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Processor::Local(local) => local,
            Processor::Remote(_) => in_process_only(),
        }
    }
}
