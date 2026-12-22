//! VST 3's inactive plugin as the layer's [`Plugin`](crate::Plugin) asks of it.

use tutti_buffers::Float;
use tutti_plugin_db::Format;
use tutti_plugin_types::{Error, InstanceId, Layout, ParamInfo, Ports, Setup, State};
use tutti_vst3::{Inactive, Plugin as Binding};

use crate::Plugin;
use crate::activate::Activated;
use crate::edits::Edits;
use crate::format::FormatPlugin;
use crate::notices::Levels;
use crate::vst3::{activate, edits, error_map, layout, notices, params, ports, state};
use tutti_plugin_types::{Closed, Failed};

impl FormatPlugin for Binding<Inactive> {
    fn format(&self) -> Format {
        Format::Vst3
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
        notices::levels(self.take_notices())
    }

    fn finish_take(&mut self, _: &mut Levels) -> Edits {
        edits::take(self)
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
            .map(crate::vst3::closed_answer)
            .map_err(|failed| {
                let (plugin, error) = failed.into_parts();
                Failed::new(
                    Plugin::Vst3(plugin),
                    error_map::vst3("close: the plugin was not closed", error),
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
