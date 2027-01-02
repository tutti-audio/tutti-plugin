//! What a [`Plugin`](crate::Plugin) asks of the format it is of: [`FormatPlugin`], which each
//! format's inactive plugin implements, and [`each_format`], the one place a value with a variant
//! per format is taken apart.

use tutti_buffers::Float;
use tutti_plugin_db::{Format, PluginId};
use tutti_plugin_types::{
    Closed, ControlPage, Error, ErrorKind, Failed, Host, Layout, MenuAction, MenuItem, NoteName,
    ParamId, ParamInfo, PluginSource, PortConfig, PortConfigId, Ports, PresetLocation, ProgramList,
    Setup, State, StatePurpose, TrackInfo,
};
use tutti_units::Normalized;

use crate::Reply;
use crate::activate::Activated;
use crate::replacement::not_said;
use tutti_rt_main_thread::MainThreadMarker;

use crate::AudioUnitProcess;
use crate::editor::ResizeAnswer;
use crate::edits::Edits;
use crate::error_map;
use crate::menu::Menus;
use crate::notices::PendingNotices;

/// Runs `$body` with `$inner` bound to what `$value` holds, whichever format's variant of `$of` it
/// is. The body is compiled once per format that is on, each with that format's type.
///
/// A macro and not a method: the value is taken by reference, by mutable reference and by value,
/// and the calls are generic.
macro_rules! each_format {
    ($value:expr, $of:ident($inner:ident) => $body:expr) => {
        match $value {
            #[cfg(feature = "clap")]
            $of::Clap($inner) => $body,
            #[cfg(feature = "vst3")]
            $of::Vst3($inner) => $body,
            #[cfg(all(feature = "au", target_os = "macos"))]
            $of::Au($inner) => $body,
        }
    };
}
pub(crate) use each_format;

/// A loaded, inactive plugin of any format.
#[derive(Debug)]
pub(crate) enum Loaded {
    #[cfg(feature = "clap")]
    Clap(tutti_clap::Plugin<tutti_clap::Inactive>),
    #[cfg(feature = "vst3")]
    Vst3(tutti_vst3::Plugin<tutti_vst3::Inactive>),
    #[cfg(all(feature = "au", target_os = "macos"))]
    Au(crate::au::AuPlugin),
}

impl Loaded {
    /// [`ControllerBinding::reports_values_late`](crate::controller::ControllerBinding), for an
    /// inactive plugin.
    pub(crate) fn reports_values_late(&self) -> bool {
        match self {
            #[cfg(all(feature = "au", target_os = "macos"))]
            Loaded::Au(_) => true,
            #[allow(unreachable_patterns, reason = "a build without other formats")]
            _ => false,
        }
    }

    /// Loads the plugin `source` names, and answers it with the id it was made by, which loads it
    /// again. Without an id the file's extension says the format.
    #[cfg_attr(
        not(all(feature = "au", target_os = "macos")),
        allow(unused_variables, reason = "the choice is an Audio Unit's alone")
    )]
    pub(crate) fn load(
        source: &PluginSource,
        host: &Host,
        process: AudioUnitProcess,
        resize: ResizeAnswer,
        menus: Menus,
        main: MainThreadMarker,
    ) -> Reply<(Loaded, PluginId)> {
        match source.id() {
            #[cfg(all(feature = "au", target_os = "macos"))]
            Some(PluginId::Au(id)) => {
                let id = *id;
                crate::reply::then_on_this_thread(
                    crate::au::load(main, id, host, process),
                    move |plugin| Ok((Loaded::Au(plugin?), PluginId::Au(id))),
                )
            }
            _ => Reply::ready(Loaded::open(source, host, resize, menus, main)),
        }
    }

    /// Loads a plugin of a format that opens a file, which answers at once.
    #[cfg_attr(
        not(any(feature = "clap", feature = "vst3")),
        allow(unused_variables, reason = "the build has no format that opens a file")
    )]
    fn open(
        source: &PluginSource,
        host: &Host,
        resize: ResizeAnswer,
        menus: Menus,
        main: MainThreadMarker,
    ) -> Result<(Loaded, PluginId), Error> {
        let file = || {
            let what = "load: a plugin of this format needs the path of its file";
            let error = || Error::new(ErrorKind::InvalidInput, what);
            source.path().ok_or_else(error)
        };
        match (source.format()?, source.id()) {
            #[cfg(feature = "clap")]
            (Format::Clap, id) => {
                let id = id.and_then(|id| match id {
                    PluginId::Clap(id) => Some(id),
                    _ => None,
                });
                crate::clap::load(main, file()?, id, host, resize, menus)
                    .map(|(plugin, id)| (Loaded::Clap(plugin), id))
            }
            #[cfg(feature = "vst3")]
            (Format::Vst3, id) => {
                let id = id.and_then(|id| match id {
                    PluginId::Vst3(uid) => Some(uid),
                    _ => None,
                });
                crate::vst3::load(main, file()?, id, host, resize, menus)
                    .map(|(plugin, id)| (Loaded::Vst3(plugin), id))
            }
            #[allow(
                unreachable_patterns,
                reason = "an arm is unreachable only when its format's feature is on"
            )]
            (other, _) => Err(error_map::unsupported("load", other)),
        }
    }
}

/// The one of `ids`, the plugins of the file a source without an id names. `show` is the id as an
/// app writes it.
pub(crate) fn only<T>(ids: Vec<T>, show: impl Fn(T) -> Option<PluginId>) -> Result<T, Error> {
    if ids.len() > 1 {
        let ids: Vec<_> = ids
            .into_iter()
            .filter_map(show)
            .map(|id| id.to_string())
            .collect();
        return Err(Error::new(
            ErrorKind::InvalidInput,
            format!(
                "load: the file has several plugins, name one: {}",
                ids.join(", ")
            ),
        ));
    }
    ids.into_iter()
        .next()
        .ok_or_else(|| Error::new(ErrorKind::NotFound, "load: the file has no plugin"))
}

/// A format's loaded, inactive plugin.
pub(crate) trait FormatPlugin: Sized {
    fn format(&self) -> Format;

    /// As [`Controller::value`](crate::Controller::value), of the plugin's own value.
    fn value(&mut self, id: ParamId) -> Result<Normalized, Error>;

    fn to_plain(&mut self, id: ParamId, value: Normalized) -> Result<f64, Error>;

    fn to_normalized(&mut self, id: ParamId, plain: f64) -> Result<Normalized, Error>;

    fn value_to_text(&mut self, id: ParamId, value: Normalized) -> Result<String, Error>;

    fn text_to_value(&mut self, id: ParamId, text: &str) -> Result<Normalized, Error>;

    /// The plugin's own name.
    fn name(&self) -> &str;

    /// Who made it, unless it gives none or a blank one.
    fn vendor(&self) -> Option<&str>;

    /// Its version, unless it gives none or a blank one.
    fn version(&self) -> Option<&str>;

    fn ports(&mut self) -> Result<Ports, Error>;

    fn params(&mut self) -> Vec<Result<ParamInfo, Error>>;

    /// Asks the plugin for the channels `layout` gives ports that declare others.
    fn request_layout(&mut self, ports: &Ports, layout: &Layout) -> Result<(), Error>;

    /// Takes what the plugin raised since the last take, as flags.
    fn take_raised(&mut self) -> PendingNotices;

    /// What a take of an inactive plugin does besides reading `raised`: makes the calls the plugin
    /// asked for, adding what they raise, and reads the edits of the plugin's user.
    fn finish_take(&mut self, raised: &mut PendingNotices) -> Edits;

    fn port_configs(&mut self) -> Result<Vec<PortConfig>, Error>;

    fn current_port_config(&mut self) -> Result<Option<PortConfigId>, Error>;

    fn select_port_config(&mut self, id: PortConfigId) -> Result<(), Error>;

    fn note_names(&mut self) -> Result<Vec<NoteName>, Error>;

    fn programs(&mut self) -> Result<Vec<ProgramList>, Error>;

    fn control_pages(&mut self) -> Result<Vec<ControlPage>, Error>;

    /// The parameter that does what `param` did in the plugin `replaced`.
    fn compatible_param(
        &mut self,
        _replaced: &PluginId,
        _param: ParamId,
    ) -> Result<Option<ParamId>, Error> {
        Err(not_said())
    }

    fn load_preset(&mut self, location: &PresetLocation, key: Option<&str>) -> Result<(), Error>;

    fn set_track(&mut self, track: &TrackInfo) -> Result<(), Error>;

    /// The plugin's items for a menu of `param`, their actions of the menu `number`.
    fn menu_items(&mut self, param: Option<ParamId>, number: u64) -> Result<Vec<MenuItem>, Error>;

    /// Runs `action`, of a menu `menus` has checked is there.
    fn run_menu_item(&mut self, action: MenuAction, menus: &Menus) -> Result<(), Error>;

    fn save_state(&mut self, purpose: StatePurpose) -> Result<State, Error>;

    /// Whether `state` has parts this plugin takes. The plugin is given none of them.
    fn check_state(&mut self, state: &State) -> Result<(), Error>;

    /// Gives the plugin the bytes of `state`, which [`check_state`](Self::check_state) passed.
    fn load_state(&mut self, state: &State, purpose: StatePurpose) -> Result<(), Error>;

    fn close(self) -> Result<Closed, Failed<Loaded>>;

    fn activate<F: Float>(
        self,
        ports: &Ports,
        setup: &Setup,
    ) -> Result<Activated<F>, Failed<Loaded>>;
}
