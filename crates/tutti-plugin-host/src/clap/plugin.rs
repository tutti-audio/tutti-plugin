//! CLAP's inactive plugin as the layer's [`Plugin`](crate::Plugin) asks of it.

use tutti_buffers::Float;
use tutti_clap::{Inactive, Plugin as Binding};
use tutti_plugin_db::Format;
use tutti_plugin_types::{Error, InstanceId, Layout, ParamInfo, Ports, Setup, State};

use crate::Plugin;
use crate::activate::Activated;
use crate::clap::notices::take_levels;
use crate::clap::{activate, error_map, layout, params, ports, state};
use crate::edits::Edits;
use crate::format::FormatPlugin;
use crate::notices::Levels;
use tutti_plugin_types::{Closed, Failed};

impl FormatPlugin for Binding<Inactive> {
    fn format(&self) -> Format {
        Format::Clap
    }

    fn instance(&self) -> InstanceId {
        InstanceId(self.id().get())
    }

    fn ports(&mut self) -> Result<Ports, Error> {
        ports::ports(self)
    }

    fn params(&mut self) -> Vec<Result<ParamInfo, Error>> {
        params::params(self)
    }

    fn request_layout(&mut self, ports: &Ports, layout: &Layout) -> Result<(), Error> {
        layout::request_layout(self, ports, layout)
    }

    fn take_levels(&mut self) -> Levels {
        take_levels(self)
    }

    /// A `request_callback` is answered here. CLAP's edits are in a block's output, which an inactive plugin has none
    /// of.
    fn finish_take(&mut self, levels: &mut Levels) -> Edits {
        if levels.callback {
            self.on_main_thread();
            levels.merge(take_levels(self));
        }
        Edits::default()
    }

    fn save_state(&mut self) -> Result<State, Error> {
        state::save(self)
    }

    fn check_state(&mut self, state: &State) -> Result<(), Error> {
        state::check(self, state)
    }

    fn load_state(&mut self, state: &State) -> Result<(), Error> {
        state::load(self, state)
    }

    fn close(self) -> Result<Closed, Failed<Plugin>> {
        Binding::close(self)
            .map(crate::clap::closed_answer)
            .map_err(|failed| {
                let (plugin, error) = failed.into_parts();
                Failed::new(
                    Plugin::Clap(plugin),
                    error_map::clap("close: the plugin was not closed", error),
                )
            })
    }

    fn activate<F: Float>(
        self,
        ports: &Ports,
        setup: &Setup,
    ) -> Result<Activated<F>, Failed<Plugin>> {
        activate::activate::<F>(self, ports, setup)
    }
}
