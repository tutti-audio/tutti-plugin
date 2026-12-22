//! What a [`Plugin`](crate::Plugin) asks of the format it is of: [`FormatPlugin`], which each format's inactive plugin
//! implements, and [`each_format`], the one place a value with a variant per format is taken apart.

use tutti_buffers::Float;
use tutti_plugin_db::Format;
use tutti_plugin_types::{Error, InstanceId, Layout, ParamInfo, Ports, Setup, State};

use crate::Plugin;
use crate::activate::Activated;
use crate::edits::Edits;
use crate::notices::Levels;
use tutti_plugin_types::{Closed, Failed};

/// Runs `$body` with `$inner` bound to what `$value` holds, whichever format's variant of `$of` it is. The body is
/// compiled once per format that is on, each with that format's type.
///
/// A macro and not a method: the value is taken by reference, by mutable reference and by value, and the calls are
/// generic.
macro_rules! each_format {
    ($value:expr, $of:ident($inner:ident) => $body:expr) => {
        match $value {
            #[cfg(feature = "clap")]
            $of::Clap($inner) => $body,
            #[cfg(feature = "vst3")]
            $of::Vst3($inner) => $body,
        }
    };
}
pub(crate) use each_format;

/// A format's loaded, inactive plugin.
pub(crate) trait FormatPlugin: Sized {
    fn format(&self) -> Format;

    fn instance(&self) -> InstanceId;

    fn ports(&mut self) -> Result<Ports, Error>;

    fn params(&mut self) -> Vec<Result<ParamInfo, Error>>;

    /// Asks the plugin for the channels `layout` gives ports that declare others.
    fn request_layout(&mut self, ports: &Ports, layout: &Layout) -> Result<(), Error>;

    /// Takes what the plugin raised since the last take, as levels.
    fn take_levels(&mut self) -> Levels;

    /// What a take of an inactive plugin does besides reading `levels`: makes the calls the plugin asked for, adding
    /// what they raise, and reads the edits of the plugin's user.
    fn finish_take(&mut self, levels: &mut Levels) -> Edits;

    fn save_state(&mut self) -> Result<State, Error>;

    /// Whether `state` has parts this plugin takes. The plugin is given none of them.
    fn check_state(&mut self, state: &State) -> Result<(), Error>;

    /// Gives the plugin the bytes of `state`, which [`check_state`](Self::check_state) passed.
    fn load_state(&mut self, state: &State) -> Result<(), Error>;

    fn close(self) -> Result<Closed, Failed<Plugin>>;

    fn activate<F: Float>(
        self,
        ports: &Ports,
        setup: &Setup,
    ) -> Result<Activated<F>, Failed<Plugin>>;
}
