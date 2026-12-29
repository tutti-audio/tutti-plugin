//! CLAP's inactive plugin as the layer's [`Plugin`](crate::Plugin) asks of it.

use crate::clap::control_pages;
use tutti_buffers::Float;
use tutti_clap::{Descriptor, Inactive, Plugin as Binding};
use tutti_plugin_db::non_blank;
use tutti_plugin_db::{ClapId, Format, PluginId};
use tutti_plugin_types::{
    Closed, ControlPage, Error, Failed, Layout, MenuAction, MenuItem, NoteName, ParamId, ParamInfo,
    PortConfig, PortConfigId, Ports, PresetLocation, ProgramList, Setup, State, StatePurpose,
    TrackInfo,
};
use tutti_units::Normalized;

use crate::activate::Activated;
use crate::clap::notices::take_raised;
use crate::clap::param_io;
use crate::clap::param_io::flushed_edits;
use crate::clap::{
    activate, error_map, layout, menu, note_names, params, port_configs, ports, presets, state,
    track,
};
use crate::edits::Edits;
use crate::format::FormatPlugin;
use crate::format::Loaded;
use crate::menu::Menus;
use crate::notices::PendingNotices;

/// The id the plugin gives itself, which a load checks.
pub(super) fn plugin_id(descriptor: &Descriptor) -> PluginId {
    let id = ClapId::new(descriptor.id.clone()).expect("a load refuses a plugin with no usable id");
    PluginId::Clap(id)
}

impl FormatPlugin for Binding<Inactive> {
    fn format(&self) -> Format {
        Format::Clap
    }

    fn value(&mut self, id: ParamId) -> Result<Normalized, Error> {
        let param = param_io::declared(self, "value", id)?;
        Ok(param_io::reading(Binding::<Inactive>::params(self), &param)?.value)
    }

    fn to_plain(&mut self, id: ParamId, value: Normalized) -> Result<f64, Error> {
        param_io::to_plain(&param_io::declared(self, "to_plain", id)?, value)
    }

    fn to_normalized(&mut self, id: ParamId, plain: f64) -> Result<Normalized, Error> {
        param_io::to_normalized(&param_io::declared(self, "to_normalized", id)?, plain)
    }

    fn value_to_text(&mut self, id: ParamId, value: Normalized) -> Result<String, Error> {
        let param = param_io::declared(self, "value_to_text", id)?;
        param_io::value_to_text(Binding::<Inactive>::params(self), &param, value)
    }

    fn text_to_value(&mut self, id: ParamId, text: &str) -> Result<Normalized, Error> {
        let param = param_io::declared(self, "text_to_value", id)?;
        param_io::text_to_value(Binding::<Inactive>::params(self), &param, text)
    }

    fn plugin_id(&self) -> PluginId {
        plugin_id(self.descriptor())
    }

    fn name(&self) -> &str {
        &self.descriptor().name
    }

    fn vendor(&self) -> Option<&str> {
        self.descriptor().vendor.as_deref().and_then(non_blank)
    }

    fn version(&self) -> Option<&str> {
        self.descriptor().version.as_deref().and_then(non_blank)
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

    fn take_raised(&mut self) -> PendingNotices {
        take_raised(self)
    }

    /// A `request_callback` is answered here, and so is a `request_flush`: `clap.params` puts an
    /// inactive plugin's flush on the main thread, and its output is where CLAP's edits are. What
    /// the plugin raises during that flush, another request for one among it, is left for the next
    /// take.
    fn finish_take(&mut self, raised: &mut PendingNotices) -> Edits {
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

    fn port_configs(&mut self) -> Result<Vec<PortConfig>, Error> {
        port_configs::port_configs(self)
    }

    fn current_port_config(&mut self) -> Result<Option<PortConfigId>, Error> {
        Ok(port_configs::current(self))
    }

    fn select_port_config(&mut self, id: PortConfigId) -> Result<(), Error> {
        port_configs::select(self, id)
    }

    fn note_names(&mut self) -> Result<Vec<NoteName>, Error> {
        note_names::note_names(self)
    }

    /// CLAP has no programs: a plugin's sounds are its presets.
    fn programs(&mut self) -> Result<Vec<ProgramList>, Error> {
        Ok(Vec::new())
    }

    fn control_pages(&mut self) -> Result<Vec<ControlPage>, Error> {
        control_pages::control_pages(self)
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
