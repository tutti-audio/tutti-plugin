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
use tutti_plugin_types::rgb::RGBA8;
use tutti_plugin_types::{
    Accepts, Activation, AutomationState, Closed, ControlMapping, ControlPage, ControllerCounts,
    Error, Event, Failed, Host, InstanceId, MenuAction, MenuItem, NoteName, Notice, Output,
    ParamChange, ParamId, ParamInfo, ParamModulation, PluginSource, PortConfig, PortConfigId,
    Ports, PresetLocation, Process, ProcessError, ProcessStatus, ProcessorCounts, ProgramList,
    PushError, Report, Setup, State, StatePurpose, TrackInfo, ValueMark,
};
use tutti_units::{Normalized, Tail};

use crate::Format;
use crate::ids::Ids;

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
fn answer<T, E>(reply: &mut client::Reply<T, E>) -> Result<T, E> {
    reply.wait_timeout(LIMIT).map_err(|e| match e {
        client::WaitTimeoutError::Failed(error) => error,
        client::WaitTimeoutError::Timeout => panic!("the server did not answer"),
    })
}

/// What the server refused, with what it gave back: a server that is gone gives nothing, and fails the case.
fn refused<T, U>(failed: Failed<Option<T>>, remote: impl FnOnce(T) -> U) -> Failed<U> {
    let (given_back, error) = failed.into_parts();
    match given_back {
        Some(given_back) => Failed::new(remote(given_back), error),
        None => panic!("the server is gone: {error}"),
    }
}

/// Waits for an answer a case has no use for the failure of.
fn answered<T>(reply: &mut client::Reply<T>) -> T {
    answer(reply).unwrap_or_else(|e| panic!("the server did not answer: {e}"))
}

/// A server's handle, with what the server says of its plugin.
pub(crate) struct PluginWithReports<T> {
    handle: T,
    reports: client::Reports,
}

impl<T> std::ops::Deref for PluginWithReports<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.handle
    }
}

impl<T> std::ops::DerefMut for PluginWithReports<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.handle
    }
}

impl<T> PluginWithReports<T> {
    /// The notices among the reports not yet read, as a take would give them.
    fn taken(&mut self) -> Vec<Notice> {
        self.taken_with_reports().0
    }

    /// The notices among the reports not yet read, and the others.
    fn taken_with_reports(&mut self) -> (Vec<Notice>, Vec<Report>) {
        let mut others = Vec::new();
        let notices: tutti_plugin_types::Notices = std::iter::from_fn(|| self.reports.try_next())
            .filter_map(|report| match report {
                client::Report::Notice(notice) => Some(notice),
                other => {
                    others.push(other);
                    None
                }
            })
            .collect();
        // In the order a take gives them in process, which the cases are written for.
        (notices.into_vec(), others)
    }
}

fn ids_of(plugin: &PluginId) -> Ids {
    Ids::of(match plugin {
        PluginId::Au(_) => Format::Au,
        _ => Format::Clap,
    })
}

/// Loads a plugin in this process, and turns the run loop until it is there, as an Audio Unit takes a while.
///
/// # Errors
///
/// What the load answers.
pub fn load_in_process(
    source: PluginSource,
    host: Host,
    main: tutti_rt_main_thread::MainThreadMarker,
) -> Result<host::Plugin, Error> {
    load_and_wake(source, host, main, || {})
}

fn load_and_wake(
    source: PluginSource,
    host: Host,
    main: tutti_rt_main_thread::MainThreadMarker,
    wake: impl Fn() + Send + Sync + 'static,
) -> Result<host::Plugin, Error> {
    // An Audio Unit's load answers later, and says so through the wake.
    let (woken, waker) = crate::au::waker();
    let host = host.with_notify(move || {
        waker();
        wake();
    });
    crate::au::answer(&mut host::Plugin::load(source, &host, main), &woken)
}

/// Registers the Audio Units of the test plugin and of the ARA test plugin in this process, which a server that is to
/// load them has to do itself. It does nothing on another system than macOS.
pub fn register_audio_units() {
    crate::au::register();
    crate::au::register_ara();
}

fn in_process_only() -> ! {
    panic!("this call is in process only: list the case in `server_skips` with why")
}

/// A loaded, inactive plugin.
pub(crate) enum Plugin {
    Local(host::Plugin),
    Remote(PluginWithReports<client::Plugin>, Ids),
}

impl Plugin {
    /// As [`Controller::hide_load`].
    pub(crate) fn hide_load(&mut self, hidden: bool) {
        if let Plugin::Remote(_, ids) = self {
            ids.load_hidden = hidden;
        }
    }

    /// The plugin, where it is in this process.
    pub(crate) fn local(&mut self) -> Option<&mut host::Plugin> {
        match self {
            Plugin::Local(local) => Some(local),
            Plugin::Remote(..) => None,
        }
    }

    pub(crate) fn load(
        hosting: Hosting<'_>,
        main: tutti_rt_main_thread::MainThreadMarker,
        path: &std::path::Path,
        id: &PluginId,
        (name, version): (&str, &str),
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Plugin, Error> {
        let source = PluginSource::new(path).with_id(id.clone());
        Plugin::load_source(hosting, main, source, Host::new(name, version), wake)
    }

    /// [`load`](Self::load) of a source the case makes itself.
    pub(crate) fn load_source(
        hosting: Hosting<'_>,
        main: tutti_rt_main_thread::MainThreadMarker,
        source: PluginSource,
        host: Host,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Plugin, Error> {
        let wake = move || {
            if let Some(wake) = &wake {
                wake();
            }
        };
        match hosting {
            Hosting::InProcess => load_and_wake(source, host, main, wake).map(Plugin::Local),
            Hosting::Server(server) => answer(&mut server.load(source, &host.with_notify(wake)))
                .map(|(handle, reports)| {
                    let ids = ids_of(&handle.plugin_id());
                    Plugin::Remote(PluginWithReports { handle, reports }, ids)
                }),
        }
    }

    pub(crate) fn id(&self) -> InstanceId {
        match self {
            Plugin::Local(plugin) => plugin.id(),
            Plugin::Remote(plugin, _) => plugin.id(),
        }
    }

    pub(crate) fn is_au(&self) -> bool {
        matches!(self.plugin_id(), PluginId::Au(_))
    }

    pub(crate) fn source(&self) -> &PluginSource {
        match self {
            Plugin::Local(plugin) => plugin.source(),
            Plugin::Remote(plugin, _) => plugin.source(),
        }
    }

    pub(crate) fn plugin_id(&self) -> PluginId {
        match self {
            Plugin::Local(plugin) => plugin.plugin_id(),
            Plugin::Remote(plugin, _) => plugin.plugin_id(),
        }
    }

    pub(crate) fn name(&self) -> &str {
        match self {
            Plugin::Local(plugin) => plugin.name(),
            Plugin::Remote(plugin, _) => plugin.name(),
        }
    }

    pub(crate) fn vendor(&self) -> Option<&str> {
        match self {
            Plugin::Local(plugin) => plugin.vendor(),
            Plugin::Remote(plugin, _) => plugin.vendor(),
        }
    }

    pub(crate) fn version(&self) -> Option<&str> {
        match self {
            Plugin::Local(plugin) => plugin.version(),
            Plugin::Remote(plugin, _) => plugin.version(),
        }
    }

    pub(crate) fn value(&mut self, id: ParamId) -> Result<Normalized, Error> {
        match self {
            Plugin::Local(plugin) => {
                let ids = ids_of(&plugin.plugin_id());
                plugin.value(ids.host_id(id))
            }
            Plugin::Remote(plugin, ids) => answer(&mut plugin.value(ids.host_id(id))),
        }
    }

    #[expect(clippy::wrong_self_convention, reason = "the hostings' name")]
    pub(crate) fn to_plain(&mut self, id: ParamId, value: Normalized) -> Result<f64, Error> {
        match self {
            Plugin::Local(plugin) => {
                let ids = ids_of(&plugin.plugin_id());
                plugin.to_plain(ids.host_id(id), value)
            }
            Plugin::Remote(plugin, ids) => answer(&mut plugin.to_plain(ids.host_id(id), value)),
        }
    }

    #[expect(clippy::wrong_self_convention, reason = "the hostings' name")]
    pub(crate) fn to_normalized(&mut self, id: ParamId, plain: f64) -> Result<Normalized, Error> {
        match self {
            Plugin::Local(plugin) => {
                let ids = ids_of(&plugin.plugin_id());
                plugin.to_normalized(ids.host_id(id), plain)
            }
            Plugin::Remote(plugin, ids) => {
                answer(&mut plugin.to_normalized(ids.host_id(id), plain))
            }
        }
    }

    pub(crate) fn value_to_text(
        &mut self,
        id: ParamId,
        value: Normalized,
    ) -> Result<String, Error> {
        match self {
            Plugin::Local(plugin) => {
                let ids = ids_of(&plugin.plugin_id());
                plugin.value_to_text(ids.host_id(id), value)
            }
            Plugin::Remote(plugin, ids) => {
                answer(&mut plugin.value_to_text(ids.host_id(id), value))
            }
        }
    }

    pub(crate) fn text_to_value(&mut self, id: ParamId, text: &str) -> Result<Normalized, Error> {
        match self {
            Plugin::Local(plugin) => {
                let ids = ids_of(&plugin.plugin_id());
                plugin.text_to_value(ids.host_id(id), text)
            }
            Plugin::Remote(plugin, ids) => answer(&mut plugin.text_to_value(ids.host_id(id), text)),
        }
    }

    pub(crate) fn ports(&mut self) -> Result<Ports, Error> {
        match self {
            Plugin::Local(plugin) => plugin.ports(),
            Plugin::Remote(plugin, _) => answer(&mut plugin.ports()),
        }
    }

    pub(crate) fn params(&mut self) -> Result<Vec<Result<ParamInfo, Error>>, Error> {
        match self {
            Plugin::Local(plugin) => plugin.params(),
            Plugin::Remote(plugin, _) => answer(&mut plugin.params()),
        }
    }

    /// What has arrived from a server, with no call made to it.
    pub(crate) fn arrived_notices(&mut self) -> Vec<Notice> {
        match self {
            Plugin::Local(_) => panic!("a plugin in process has nothing arrive"),
            Plugin::Remote(plugin, ids) => ids.notices(plugin.taken()),
        }
    }

    /// From a server, after a save, as [`Controller::take_notices`].
    pub(crate) fn take_notices(&mut self) -> Vec<Notice> {
        match self {
            Plugin::Local(plugin) => {
                let mut ids = ids_of(&plugin.plugin_id());
                ids.notices(plugin.take_notices())
            }
            Plugin::Remote(plugin, ids) => {
                answered(&mut plugin.save(StatePurpose::Project));
                ids.notices(plugin.taken())
            }
        }
    }

    pub(crate) fn activate<F: Float>(
        self,
        setup: Setup,
    ) -> Result<(Controller, Processor<F>), Failed<Plugin>> {
        match self {
            Plugin::Local(plugin) => {
                let ids = ids_of(&plugin.plugin_id());
                match plugin.activate::<F>(setup) {
                    Ok((controller, processor)) => Ok((
                        Controller::Local(controller, ids),
                        Processor::Local(processor, ids),
                    )),
                    Err(failed) => Err(failed.map(Plugin::Local)),
                }
            }
            Plugin::Remote(PluginWithReports { handle, reports }, ids) => {
                match answer(&mut handle.activate::<F>(setup)) {
                    Ok((handle, processor)) => {
                        // The activation read the values, so a load before it is told no more.
                        let ids = ids_of(&handle.plugin_id());
                        Ok((
                            Controller::Remote(PluginWithReports { handle, reports }, ids),
                            Processor::Remote(processor, ids),
                        ))
                    }
                    Err(failed) => Err(refused(failed, |handle| {
                        Plugin::Remote(PluginWithReports { handle, reports }, ids)
                    })),
                }
            }
        }
    }

    pub(crate) fn close(self) -> Result<Closed, Failed<Plugin>> {
        match self {
            Plugin::Local(plugin) => plugin.close().map_err(|failed| failed.map(Plugin::Local)),
            Plugin::Remote(plugin, _) => Ok(answered(&mut plugin.handle.close())),
        }
    }

    pub(crate) fn port_configs(&mut self) -> Result<Vec<PortConfig>, Error> {
        match self {
            Plugin::Local(plugin) => plugin.port_configs(),
            Plugin::Remote(plugin, _) => answer(&mut plugin.port_configs()),
        }
    }

    pub(crate) fn current_port_config(&mut self) -> Result<Option<PortConfigId>, Error> {
        match self {
            Plugin::Local(plugin) => plugin.current_port_config(),
            Plugin::Remote(plugin, _) => answer(&mut plugin.current_port_config()),
        }
    }

    pub(crate) fn select_port_config(&mut self, id: PortConfigId) -> Result<(), Error> {
        match self {
            Plugin::Local(plugin) => plugin.select_port_config(id),
            Plugin::Remote(plugin, _) => answer(&mut plugin.select_port_config(id)),
        }
    }

    pub(crate) fn compatible_param(
        &mut self,
        replaced: &PluginId,
        param: ParamId,
    ) -> Result<Option<ParamId>, Error> {
        match self {
            Plugin::Local(plugin) => plugin.compatible_param(replaced, param),
            Plugin::Remote(plugin, _) => answer(&mut plugin.compatible_param(replaced, param)),
        }
    }

    pub(crate) fn note_names(&mut self) -> Result<Vec<NoteName>, Error> {
        match self {
            Plugin::Local(plugin) => plugin.note_names(),
            Plugin::Remote(plugin, _) => answer(&mut plugin.note_names()),
        }
    }

    pub(crate) fn programs(&mut self) -> Result<Vec<ProgramList>, Error> {
        match self {
            Plugin::Local(plugin) => plugin.programs(),
            Plugin::Remote(plugin, _) => answer(&mut plugin.programs()),
        }
    }

    pub(crate) fn menu_items(&mut self, param: Option<ParamId>) -> Result<Vec<MenuItem>, Error> {
        match self {
            Plugin::Local(plugin) => {
                let ids = ids_of(&plugin.plugin_id());
                plugin.menu_items(param.map(|id| ids.host_id(id)))
            }
            Plugin::Remote(plugin, ids) => {
                answer(&mut plugin.menu_items(param.map(|id| ids.host_id(id))))
            }
        }
    }

    pub(crate) fn run_menu_item(&mut self, action: MenuAction) -> Result<(), Error> {
        match self {
            Plugin::Local(plugin) => plugin.run_menu_item(action),
            Plugin::Remote(plugin, _) => answer(&mut plugin.run_menu_item(action)),
        }
    }

    pub(crate) fn load_preset(
        &mut self,
        location: PresetLocation,
        key: Option<&str>,
    ) -> Result<(), Error> {
        match self {
            Plugin::Local(plugin) => plugin.load_preset(location, key),
            Plugin::Remote(plugin, _) => answer(&mut plugin.load_preset(location, key)),
        }
    }

    pub(crate) fn control_pages(&mut self) -> Result<Vec<ControlPage>, Error> {
        match self {
            Plugin::Local(plugin) => {
                let ids = ids_of(&plugin.plugin_id());
                ids.pages(plugin.control_pages())
            }
            Plugin::Remote(plugin, ids) => ids.pages(answer(&mut plugin.control_pages())),
        }
    }

    pub(crate) fn set_track(&mut self, track: &TrackInfo) -> Result<(), Error> {
        match self {
            Plugin::Local(plugin) => plugin.set_track(track),
            Plugin::Remote(plugin, _) => answer(&mut plugin.set_track(track)),
        }
    }

    pub(crate) fn save(&mut self, purpose: StatePurpose) -> Result<State, Error> {
        match self {
            Plugin::Local(plugin) => {
                let ids = ids_of(&plugin.plugin_id());
                ids.numbered_state(plugin.save(purpose))
            }
            Plugin::Remote(plugin, ids) => ids.numbered_state(answer(&mut plugin.save(purpose))),
        }
    }

    pub(crate) fn restore(
        &mut self,
        state: &State,
        purpose: StatePurpose,
    ) -> Result<Vec<(ParamId, Error)>, Error> {
        match self {
            Plugin::Local(plugin) => {
                let ids = ids_of(&plugin.plugin_id());
                ids.errors(plugin.restore(&ids.state_to_host(state), purpose))
            }
            Plugin::Remote(plugin, ids) => {
                let state = ids.state_to_host(state);
                ids.errors(answer(&mut plugin.restore(&state, purpose)))
            }
        }
    }
}

/// What [`Controller::deactivate`] gives back.
#[derive(Debug)]
pub(crate) struct Deactivated {
    pub(crate) plugin: Plugin,
    pub(crate) stop_error: Option<Error>,
    pub(crate) pending: Vec<(ParamId, Normalized)>,
    pub(crate) notices: Vec<Notice>,
    /// In a server, what its stream had beside the notices by the answer.
    pub(crate) reports: Vec<Report>,
}

/// An activation's main-thread half.
pub(crate) enum Controller {
    Local(host::Controller, Ids),
    Remote(PluginWithReports<client::Controller>, Ids),
}

impl Controller {
    /// Whether the next take leaves out the values notice of the state load just made, see [`Ids::notices`].
    pub(crate) fn hide_load(&mut self, hidden: bool) {
        match self {
            Controller::Local(_, ids) | Controller::Remote(_, ids) => ids.load_hidden = hidden,
        }
    }

    pub(crate) fn is_au(&self) -> bool {
        match self {
            Controller::Local(_, ids) | Controller::Remote(_, ids) => ids.is_au(),
        }
    }

    /// The tail now. From a server, as of the reports taken so far.
    pub(crate) fn tail(&mut self) -> Tail {
        match self {
            Controller::Local(controller, _) => controller.tail(),
            Controller::Remote(controller, _) => controller.tail(),
        }
    }

    pub(crate) fn activation(&self) -> &Activation {
        match self {
            Controller::Local(controller, _) => controller.activation(),
            Controller::Remote(controller, _) => controller.activation(),
        }
    }

    pub(crate) fn check_writable(&mut self) -> Vec<(ParamId, Result<(), Error>)> {
        match self {
            Controller::Local(controller, ids) => ids.values(controller.check_writable()),
            Controller::Remote(controller, ids) => ids.values(controller.check_writable()),
        }
    }

    pub(crate) fn set(&mut self, id: ParamId, value: Normalized) -> Result<(), Error> {
        match self {
            Controller::Local(controller, ids) => controller.set(ids.host_id(id), value),
            Controller::Remote(controller, ids) => controller.set(ids.host_id(id), value).map(drop),
        }
    }

    /// Returns once the plugin's controller has every value set so far, so that a block or flush
    /// sent from here on brings them. A server asks it first, on its main thread; in this process
    /// it has them when `set` returns.
    #[track_caller]
    pub(crate) fn wait_for_the_controller(&mut self) {
        if let Controller::Remote(controller, _) = self {
            // Any request is answered after the values given before it.
            let id = controller.check_writable()[0].0;
            answer(&mut controller.value_to_text(id, Normalized::MIN)).expect("an answer");
        }
    }

    pub(crate) fn set_all(&mut self, values: &[(ParamId, Normalized)]) -> Result<ValueMark, Error> {
        let (Controller::Local(_, ids) | Controller::Remote(_, ids)) = self;
        let values: Vec<_> = values
            .iter()
            .map(|&(id, value)| (ids.host_id(id), value))
            .collect();
        match self {
            Controller::Local(controller, _) => controller.set_all(&values),
            Controller::Remote(controller, _) => controller.set_all(&values),
        }
    }

    pub(crate) fn read_values(&mut self) -> Result<ValueMark, Error> {
        match self {
            Controller::Local(controller, _) => controller.read_values(),
            Controller::Remote(controller, _) => controller.read_values(),
        }
    }

    /// The reports that are there now, their ids as the cases have them.
    pub(crate) fn reports(&mut self) -> Vec<Report> {
        match self {
            Controller::Local(controller, ids) => {
                std::iter::from_fn(|| controller.try_next_report())
                    .map(|report| ids.report(report))
                    .collect()
            }
            Controller::Remote(controller, ids) => {
                std::iter::from_fn(|| controller.reports.try_next())
                    .map(|report| ids.report(report))
                    .collect()
            }
        }
    }

    pub(crate) fn value(&mut self, id: ParamId) -> Result<Normalized, Error> {
        match self {
            Controller::Local(controller, ids) => controller.value(ids.host_id(id)),
            Controller::Remote(controller, ids) => answer(&mut controller.value(ids.host_id(id))),
        }
    }

    pub(crate) fn source(&self) -> &PluginSource {
        match self {
            Controller::Local(controller, _) => controller.source(),
            Controller::Remote(controller, _) => controller.source(),
        }
    }

    pub(crate) fn plugin_id(&self) -> PluginId {
        match self {
            Controller::Local(controller, _) => controller.plugin_id(),
            Controller::Remote(controller, _) => controller.plugin_id(),
        }
    }

    pub(crate) fn name(&self) -> &str {
        match self {
            Controller::Local(controller, _) => controller.name(),
            Controller::Remote(controller, _) => controller.name(),
        }
    }

    pub(crate) fn vendor(&self) -> Option<&str> {
        match self {
            Controller::Local(controller, _) => controller.vendor(),
            Controller::Remote(controller, _) => controller.vendor(),
        }
    }

    pub(crate) fn version(&self) -> Option<&str> {
        match self {
            Controller::Local(controller, _) => controller.version(),
            Controller::Remote(controller, _) => controller.version(),
        }
    }

    pub(crate) fn params(&mut self) -> Result<Vec<Result<ParamInfo, Error>>, Error> {
        match self {
            Controller::Local(controller, _) => controller.params(),
            Controller::Remote(controller, _) => answer(&mut controller.params()),
        }
    }

    pub(crate) fn value_to_text(
        &mut self,
        id: ParamId,
        value: Normalized,
    ) -> Result<String, Error> {
        match self {
            Controller::Local(controller, ids) => controller.value_to_text(ids.host_id(id), value),
            Controller::Remote(controller, ids) => {
                answer(&mut controller.value_to_text(ids.host_id(id), value))
            }
        }
    }

    pub(crate) fn text_to_value(&mut self, id: ParamId, text: &str) -> Result<Normalized, Error> {
        match self {
            Controller::Local(controller, ids) => controller.text_to_value(ids.host_id(id), text),
            Controller::Remote(controller, ids) => {
                answer(&mut controller.text_to_value(ids.host_id(id), text))
            }
        }
    }

    #[expect(clippy::wrong_self_convention, reason = "the hostings' name")]
    pub(crate) fn to_plain(&mut self, id: ParamId, value: Normalized) -> Result<f64, Error> {
        match self {
            Controller::Local(controller, ids) => controller.to_plain(ids.host_id(id), value),
            Controller::Remote(controller, ids) => {
                answer(&mut controller.to_plain(ids.host_id(id), value))
            }
        }
    }

    #[expect(clippy::wrong_self_convention, reason = "the hostings' name")]
    pub(crate) fn to_normalized(&mut self, id: ParamId, plain: f64) -> Result<Normalized, Error> {
        match self {
            Controller::Local(controller, ids) => controller.to_normalized(ids.host_id(id), plain),
            Controller::Remote(controller, ids) => {
                answer(&mut controller.to_normalized(ids.host_id(id), plain))
            }
        }
    }

    pub(crate) fn pending(&self) -> Vec<(ParamId, Normalized)> {
        match self {
            Controller::Local(controller, ids) => ids.values(controller.pending()),
            Controller::Remote(controller, ids) => ids.values(controller.pending()),
        }
    }

    /// As [`Plugin::arrived_notices`].
    pub(crate) fn arrived_notices(&mut self) -> Vec<Notice> {
        match self {
            Controller::Local(..) => panic!("a plugin in process has nothing arrive"),
            Controller::Remote(controller, ids) => ids.notices(controller.taken()),
        }
    }

    /// As the hosting's `set_controller_value`, in process only.
    pub(crate) fn set_controller_value(
        &mut self,
        id: ParamId,
        value: Normalized,
    ) -> Result<(), Error> {
        match self {
            Controller::Local(controller, ids) => {
                controller.set_controller_value(ids.host_id(id), value)
            }
            Controller::Remote(..) => in_process_only(),
        }
    }

    /// In process, what the plugin told the host. From a server, the same after a call that the server answers once it
    /// has taken what the blocks before it raised: a save, the one call that changes nothing.
    pub(crate) fn take_notices(&mut self) -> Vec<Notice> {
        match self {
            Controller::Local(controller, ids) => ids.notices(controller.take_notices()),
            Controller::Remote(controller, ids) => {
                answered(&mut controller.save(StatePurpose::Project));
                ids.notices(controller.taken())
            }
        }
    }

    pub(crate) fn counts(&mut self) -> ControllerCounts {
        match self {
            Controller::Local(controller, _) => controller.counts(),
            Controller::Remote(controller, _) => controller.counts(),
        }
    }

    pub(crate) fn set_bypass(&mut self, bypass: bool) -> Result<(), Error> {
        match self {
            Controller::Local(controller, _) => controller.set_bypass(bypass),
            Controller::Remote(controller, _) => answer(&mut controller.set_bypass(bypass)),
        }
    }

    pub(crate) fn is_bypassed(&mut self) -> Result<bool, Error> {
        match self {
            Controller::Local(controller, _) => controller.is_bypassed(),
            Controller::Remote(controller, _) => answer(&mut controller.is_bypassed()),
        }
    }

    pub(crate) fn note_names(&mut self) -> Result<Vec<NoteName>, Error> {
        match self {
            Controller::Local(controller, _) => controller.note_names(),
            Controller::Remote(controller, _) => answer(&mut controller.note_names()),
        }
    }

    pub(crate) fn programs(&mut self) -> Result<Vec<ProgramList>, Error> {
        match self {
            Controller::Local(controller, _) => controller.programs(),
            Controller::Remote(controller, _) => answer(&mut controller.programs()),
        }
    }

    pub(crate) fn menu_items(&mut self, param: Option<ParamId>) -> Result<Vec<MenuItem>, Error> {
        match self {
            Controller::Local(controller, ids) => {
                controller.menu_items(param.map(|id| ids.host_id(id)))
            }
            Controller::Remote(controller, ids) => {
                answer(&mut controller.menu_items(param.map(|id| ids.host_id(id))))
            }
        }
    }

    pub(crate) fn run_menu_item(&mut self, action: MenuAction) -> Result<(), Error> {
        match self {
            Controller::Local(controller, _) => controller.run_menu_item(action),
            Controller::Remote(controller, _) => answer(&mut controller.run_menu_item(action)),
        }
    }

    pub(crate) fn load_preset(
        &mut self,
        location: PresetLocation,
        key: Option<&str>,
    ) -> Result<(), Error> {
        match self {
            Controller::Local(controller, _) => controller.load_preset(location, key),
            Controller::Remote(controller, _) => answer(&mut controller.load_preset(location, key)),
        }
    }

    pub(crate) fn control_pages(&mut self) -> Result<Vec<ControlPage>, Error> {
        match self {
            Controller::Local(controller, ids) => ids.pages(controller.control_pages()),
            Controller::Remote(controller, ids) => {
                ids.pages(answer(&mut controller.control_pages()))
            }
        }
    }

    pub(crate) fn show_automation(
        &mut self,
        id: ParamId,
        state: AutomationState,
        color: Option<RGBA8>,
    ) -> Result<(), Error> {
        match self {
            Controller::Local(controller, ids) => {
                controller.show_automation(ids.host_id(id), state, color)
            }
            Controller::Remote(controller, ids) => {
                answer(&mut controller.show_automation(ids.host_id(id), state, color))
            }
        }
    }

    pub(crate) fn show_mapping(
        &mut self,
        id: ParamId,
        mapping: Option<&ControlMapping>,
    ) -> Result<(), Error> {
        match self {
            Controller::Local(controller, ids) => controller.show_mapping(ids.host_id(id), mapping),
            Controller::Remote(controller, ids) => {
                answer(&mut controller.show_mapping(ids.host_id(id), mapping))
            }
        }
    }

    /// Asks the server for a change of the track, and does not wait for its answer.
    ///
    /// # Panics
    ///
    /// In process, where the call returns once the plugin has.
    pub(crate) fn begin_set_track(&mut self, track: &TrackInfo) -> client::Reply<()> {
        match self {
            Controller::Local(..) => panic!("an in-process call has no answer to wait for"),
            Controller::Remote(controller, _) => controller.set_track(track),
        }
    }

    pub(crate) fn set_track(&mut self, track: &TrackInfo) -> Result<(), Error> {
        match self {
            Controller::Local(controller, _) => controller.set_track(track),
            Controller::Remote(controller, _) => answer(&mut controller.set_track(track)),
        }
    }

    /// Asks the server for the state, and does not wait for its answer.
    ///
    /// # Panics
    ///
    /// In process, where the call returns once the plugin has.
    pub(crate) fn begin_save(&mut self, purpose: StatePurpose) -> client::Reply<State> {
        match self {
            Controller::Local(..) => panic!("an in-process call has no answer to wait for"),
            Controller::Remote(controller, _) => controller.save(purpose),
        }
    }

    pub(crate) fn save(&mut self, purpose: StatePurpose) -> Result<State, Error> {
        match self {
            Controller::Local(controller, ids) => ids.numbered_state(controller.save(purpose)),
            Controller::Remote(controller, ids) => {
                ids.numbered_state(answer(&mut controller.save(purpose)))
            }
        }
    }

    /// What [`begin_save`](Self::begin_save) was answered, with the ids the test uses.
    pub(crate) fn finish_save(&mut self, mut reply: client::Reply<State>) -> Result<State, Error> {
        match self {
            Controller::Local(..) => panic!("an in-process call has no answer to wait for"),
            Controller::Remote(_, ids) => ids.numbered_state(answer(&mut reply)),
        }
    }

    pub(crate) fn restore(
        &mut self,
        state: &State,
        purpose: StatePurpose,
    ) -> Result<Vec<(ParamId, Error)>, Error> {
        match self {
            Controller::Local(controller, ids) => {
                let state = ids.state_to_host(state);
                ids.errors(controller.restore(&state, purpose))
            }
            Controller::Remote(controller, ids) => {
                let state = ids.state_to_host(state);
                ids.errors(answer(&mut controller.restore(&state, purpose)))
            }
        }
    }

    // The failure gives both halves back, as the hosting's own does.
    #[allow(clippy::result_large_err)]
    pub(crate) fn deactivate<F: Float>(
        self,
        processor: Processor<F>,
    ) -> Result<Deactivated, Failed<(Controller, Processor<F>)>> {
        match (self, processor) {
            (Controller::Local(controller, mut ids), Processor::Local(processor, _)) => {
                match controller.deactivate(processor) {
                    Ok(deactivated) => {
                        let mut plugin = deactivated.plugin;
                        let mut notices = Vec::new();
                        let mut reports = Vec::new();
                        while let Some(report) = plugin.try_next_report() {
                            match report {
                                Report::Notice(notice) => notices.push(notice),
                                other => reports.push(other),
                            }
                        }
                        let notices = ids.notices(notices);
                        let reports = reports
                            .into_iter()
                            .map(|report| ids.report(report))
                            .collect();
                        Ok(Deactivated {
                            plugin: Plugin::Local(plugin),
                            stop_error: deactivated.stop_error,
                            pending: ids.values(deactivated.pending),
                            notices,
                            reports,
                        })
                    }
                    Err(failed) => {
                        Err(failed
                            .map(|(c, p)| (Controller::Local(c, ids), Processor::Local(p, ids))))
                    }
                }
            }
            (Controller::Remote(controller, mut ids), Processor::Remote(processor, _)) => {
                let PluginWithReports { handle, reports } = controller;
                match answer(&mut handle.deactivate(processor)) {
                    Ok(deactivated) => {
                        let mut plugin = PluginWithReports {
                            handle: deactivated.plugin,
                            reports,
                        };
                        // Before the ids go with the plugin: this take is the one a load is hidden from.
                        let (notices, reports) = plugin.taken_with_reports();
                        let notices = ids.notices(notices);
                        let reports = reports
                            .into_iter()
                            .map(|report| ids.report(report))
                            .collect();
                        Ok(Deactivated {
                            plugin: Plugin::Remote(plugin, ids),
                            stop_error: deactivated.stop_error,
                            pending: ids.values(deactivated.pending),
                            notices,
                            reports,
                        })
                    }
                    Err(failed) => Err(refused(failed, |(handle, p)| {
                        (
                            Controller::Remote(PluginWithReports { handle, reports }, ids),
                            Processor::Remote(p, ids),
                        )
                    })),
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
            (Controller::Local(controller, ids), Processor::Local(processor, _)) => {
                controller.close(processor).map_err(|failed| {
                    failed.map(|(c, p)| (Controller::Local(c, ids), Processor::Local(p, ids)))
                })
            }
            (Controller::Remote(controller, ids), Processor::Remote(processor, _)) => {
                let PluginWithReports { handle, reports } = controller;
                answer(&mut handle.close(processor)).map_err(|failed| {
                    refused(failed, |(handle, p)| {
                        (
                            Controller::Remote(PluginWithReports { handle, reports }, ids),
                            Processor::Remote(p, ids),
                        )
                    })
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
            Plugin::Remote(plugin, _) => plugin.fmt(f),
        }
    }
}

impl fmt::Debug for Controller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Controller::Local(controller, _) => controller.fmt(f),
            Controller::Remote(controller, _) => controller.fmt(f),
        }
    }
}

/// An activation's audio-thread half.
pub(crate) enum Processor<F: Float> {
    Local(host::Processor<F>, Ids),
    Remote(client::Processor<F>, Ids),
}

impl<F: Float> fmt::Debug for Processor<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Processor::Local(processor, _) => processor.fmt(f),
            Processor::Remote(processor, _) => processor.fmt(f),
        }
    }
}

impl<F: Float> Processor<F> {
    pub(crate) fn accepts(&self) -> &Accepts {
        match self {
            Processor::Local(processor, _) => processor.accepts(),
            Processor::Remote(processor, _) => processor.accepts(),
        }
    }

    pub(crate) fn push_event<'a>(
        &mut self,
        event: Timed<Event<'a>>,
    ) -> Result<(), PushError<Timed<Event<'a>>>> {
        match self {
            Processor::Local(processor, _) => processor.push_event(event),
            Processor::Remote(processor, _) => processor.push_event(event),
        }
    }

    pub(crate) fn push_param(
        &mut self,
        change: Timed<ParamChange>,
    ) -> Result<(), PushError<Timed<ParamChange>>> {
        let numbered = |change: Timed<ParamChange>, id| Timed {
            offset: change.offset,
            value: ParamChange {
                id,
                value: change.value.value,
            },
        };
        let number = change.value.id;
        match self {
            Processor::Local(processor, ids) => {
                processor.push_param(numbered(change, ids.host_id(number)))
            }
            Processor::Remote(processor, ids) => {
                processor.push_param(numbered(change, ids.host_id(number)))
            }
        }
        .map_err(|refused| {
            let kind = refused.kind();
            PushError::new(kind, numbered(refused.into_inner(), number))
        })
    }

    pub(crate) fn push_modulation(
        &mut self,
        modulation: Timed<ParamModulation>,
    ) -> Result<(), PushError<Timed<ParamModulation>>> {
        let called = |mut modulation: Timed<ParamModulation>, id| {
            modulation.value.id = id;
            modulation
        };
        let number = modulation.value.id;
        match self {
            Processor::Local(processor, ids) => {
                processor.push_modulation(called(modulation, ids.host_id(number)))
            }
            Processor::Remote(processor, ids) => {
                processor.push_modulation(called(modulation, ids.host_id(number)))
            }
        }
        .map_err(|refused| {
            let kind = refused.kind();
            PushError::new(kind, called(refused.into_inner(), number))
        })
    }

    /// In process, `process`. From a server, the block sent and its answer received.
    pub(crate) fn process(
        &mut self,
        mut block: Process<'_, '_, '_, F>,
        out: &mut Output,
    ) -> Result<ProcessStatus, ProcessError> {
        match self {
            Processor::Local(processor, _) => processor.process(block, out),
            Processor::Remote(processor, _) => {
                let _realtime = tutti_rt_scope::RealtimeScope::enter();
                out.clear();
                let audio: &mut [PlanesMut<'_, F>] = std::mem::take(&mut block.audio_out);
                processor.send(block)?;
                processor
                    .recv_deadline(Instant::now() + LIMIT, audio, out)
                    .map(|status| status.expect("a block has a status"))
            }
        }
    }

    pub(crate) fn flush(&mut self, out: &mut Output) -> Result<(), ProcessError> {
        match self {
            Processor::Local(processor, _) => processor.flush(out),
            Processor::Remote(processor, _) => {
                let _realtime = tutti_rt_scope::RealtimeScope::enter();
                out.clear();
                processor.flush()?;
                let status = processor.recv_deadline(Instant::now() + LIMIT, &mut [], out)?;
                assert_eq!(status, None, "a flush has no status");
                Ok(())
            }
        }
    }

    /// From a server a reset is never refused here: it goes with the next request.
    pub(crate) fn reset(&mut self) -> Result<(), ProcessError> {
        match self {
            Processor::Local(processor, _) => processor.reset(),
            Processor::Remote(processor, _) => {
                processor.reset();
                Ok(())
            }
        }
    }

    pub(crate) fn has_pending_values(&mut self) -> bool {
        let _realtime = tutti_rt_scope::RealtimeScope::enter();
        match self {
            Processor::Local(processor, _) => processor.has_pending_values(),
            Processor::Remote(processor, _) => processor.has_pending_values(),
        }
    }

    pub(crate) fn in_gesture(&self, id: ParamId) -> bool {
        match self {
            Processor::Local(processor, ids) => processor.in_gesture(ids.host_id(id)),
            Processor::Remote(processor, ids) => {
                let _realtime = tutti_rt_scope::RealtimeScope::enter();
                processor.in_gesture(ids.host_id(id))
            }
        }
    }

    pub(crate) fn counts(&self) -> ProcessorCounts {
        match self {
            Processor::Local(processor, _) => processor.counts(),
            Processor::Remote(processor, _) => processor.counts(),
        }
    }
}

impl Deref for Plugin {
    type Target = host::Plugin;

    fn deref(&self) -> &Self::Target {
        match self {
            Plugin::Local(local) => local,
            Plugin::Remote(..) => in_process_only(),
        }
    }
}

impl DerefMut for Plugin {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Plugin::Local(local) => local,
            Plugin::Remote(..) => in_process_only(),
        }
    }
}

impl Deref for Controller {
    type Target = host::Controller;

    fn deref(&self) -> &Self::Target {
        match self {
            Controller::Local(local, _) => local,
            Controller::Remote(..) => in_process_only(),
        }
    }
}

impl DerefMut for Controller {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Controller::Local(local, _) => local,
            Controller::Remote(..) => in_process_only(),
        }
    }
}

impl<F: Float> Processor<F> {
    /// As the hosting's `set_value`, in process only.
    pub(crate) fn set_value(&mut self, change: ParamChange) -> Result<(), PushError<ParamChange>> {
        match self {
            Processor::Local(processor, ids) => {
                let id = ids.host_id(change.id);
                processor
                    .set_value(ParamChange {
                        id,
                        value: change.value,
                    })
                    .map_err(|refused| {
                        let kind = refused.kind();
                        PushError::new(kind, change)
                    })
            }
            Processor::Remote(..) => in_process_only(),
        }
    }

    /// As the hosting's `take_gestures`, in process only.
    pub(crate) fn take_gestures(&mut self, mut changed: impl FnMut(ParamId, bool)) {
        match self {
            Processor::Local(processor, ids) => {
                let ids = *ids;
                processor.take_gestures(|id, open| changed(ids.number_of(id), open));
            }
            Processor::Remote(..) => in_process_only(),
        }
    }
}

impl<F: Float> Deref for Processor<F> {
    type Target = host::Processor<F>;

    fn deref(&self) -> &Self::Target {
        match self {
            Processor::Local(local, _) => local,
            Processor::Remote(..) => in_process_only(),
        }
    }
}

impl<F: Float> DerefMut for Processor<F> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Processor::Local(local, _) => local,
            Processor::Remote(..) => in_process_only(),
        }
    }
}
