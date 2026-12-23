//! CLAP's inactive plugin as the layer's [`Plugin`](crate::Plugin) asks of it.

use tutti_buffers::Float;
use tutti_clap::{Descriptor, Inactive, Plugin as Binding};
use tutti_plugin_db::{ClapId, Format, PluginId};
use tutti_plugin_types::{
    Closed, Error, Failed, Layout, MenuAction, MenuItem, NoteName, ParamId, ParamInfo, Ports,
    PresetLocation, ProgramList, Setup, State, StatePurpose, TrackInfo,
};

use crate::activate::Activated;
use crate::clap::notices::take_raised;
use crate::clap::param_io::flushed_edits;
use crate::clap::{
    activate, error_map, layout, menu, note_names, params, ports, presets, state, track,
};
use crate::edits::Edits;
use crate::format::FormatPlugin;
use crate::format::Loaded;
use crate::menu::Menus;
use crate::notices::Raised;

/// The id the plugin was created by.
pub(super) fn plugin_id(descriptor: &Descriptor) -> PluginId {
    let id = ClapId::new(descriptor.id.clone()).expect("a plugin is created only by a usable id");
    PluginId::Clap(id)
}

impl FormatPlugin for Binding<Inactive> {
    fn format(&self) -> Format {
        Format::Clap
    }

    fn plugin_id(&self) -> PluginId {
        plugin_id(self.descriptor())
    }

    fn name(&self) -> &str {
        &self.descriptor().name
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

    fn take_raised(&mut self) -> Raised {
        take_raised(self)
    }

    /// A `request_callback` is answered here, and so is a `request_flush`: `clap.params` puts an inactive plugin's
    /// flush on the main thread, and its output is where CLAP's edits are. What the plugin raises during that flush,
    /// another request for one among it, is left for the next take.
    fn finish_take(&mut self, raised: &mut Raised) -> Edits {
        if raised.callback {
            self.on_main_thread();
            raised.merge(take_raised(self));
        }
        let mut edits = Edits::default();
        if std::mem::take(&mut raised.flush) {
            edits.notices = flushed_edits(self);
        }
        edits
    }

    fn note_names(&mut self) -> Result<Vec<NoteName>, Error> {
        note_names::note_names(self)
    }

    /// CLAP has no programs: a plugin's sounds are its presets.
    fn programs(&mut self) -> Result<Vec<ProgramList>, Error> {
        Ok(Vec::new())
    }

    fn load_preset(&mut self, location: &PresetLocation, key: Option<&str>) -> Result<(), Error> {
        presets::load(self, location, key)
    }

    fn set_track(&mut self, track: &TrackInfo) -> Result<(), Error> {
        track::set(self, track)
    }

    fn menu_items(&mut self, param: Option<ParamId>, number: u64) -> Result<Vec<MenuItem>, Error> {
        menu::items(self, param, number)
    }

    fn run_menu_item(&mut self, action: MenuAction, menus: &Menus) -> Result<(), Error> {
        menu::run(self, action, menus)
    }

    fn save_state(&mut self, purpose: StatePurpose) -> Result<State, Error> {
        state::save(self, purpose)
    }

    fn check_state(&mut self, state: &State) -> Result<(), Error> {
        state::check(self, state)
    }

    fn load_state(&mut self, state: &State, purpose: StatePurpose) -> Result<(), Error> {
        state::load(self, state, purpose)
    }

    fn close(self) -> Result<Closed, Failed<Loaded>> {
        Binding::close(self)
            .map(crate::clap::closed_answer)
            .map_err(|failed| {
                let (plugin, error) = failed.into_parts();
                Failed::new(
                    Loaded::Clap(plugin),
                    error_map::clap("close: the plugin was not closed", error),
                )
            })
    }

    fn activate<F: Float>(
        self,
        ports: &Ports,
        setup: &Setup,
    ) -> Result<Activated<F>, Failed<Loaded>> {
        activate::activate::<F>(self, ports, setup)
    }
}
