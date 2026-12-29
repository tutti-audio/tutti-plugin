//! VST 3's inactive plugin as the layer's [`Plugin`](crate::Plugin) asks of it.

use crate::vst3::control_pages;
use tutti_buffers::Float;
use tutti_plugin_db::non_blank;
use tutti_plugin_db::{Format, PluginId};
use tutti_plugin_types::{
    Closed, ControlPage, Error, ErrorKind, Failed, Layout, MenuAction, MenuItem, NoteName, ParamId,
    ParamInfo, PortConfig, PortConfigId, Ports, PresetLocation, ProgramList, Setup, State,
    StatePurpose, TrackInfo,
};
use tutti_units::Normalized;
use tutti_vst3::{ClassId, Direction, Inactive, Plugin as Binding};

use crate::activate::Activated;
use crate::edits::Edits;
use crate::format::FormatPlugin;
use crate::format::Loaded;
use crate::menu::Menus;
use crate::notices::PendingNotices;
use crate::replacement::not_said;
use crate::vst3::param_io;
use crate::vst3::{
    activate, edits, error_map, layout, menu, note_names, notices, params, ports, presets,
    programs, state, track,
};

/// The id of the class, as it is printed: Steinberg's order, on every OS.
pub(super) fn plugin_id(class: &ClassId) -> PluginId {
    let uid = class
        .to_string()
        .parse()
        .expect("a class id prints as 32 hex digits");
    PluginId::Vst3(uid)
}

impl FormatPlugin for Binding<Inactive> {
    fn format(&self) -> Format {
        Format::Vst3
    }

    fn value(&mut self, id: ParamId) -> Result<Normalized, Error> {
        param_io::declared(self, "value", id)?;
        Ok(param_io::reading(self, id)?.value)
    }

    fn to_plain(&mut self, id: ParamId, value: Normalized) -> Result<f64, Error> {
        param_io::declared(self, "to_plain", id)?;
        param_io::to_plain(self, id, value)
    }

    fn to_normalized(&mut self, id: ParamId, plain: f64) -> Result<Normalized, Error> {
        param_io::declared(self, "to_normalized", id)?;
        param_io::to_normalized(self, id, plain)
    }

    fn value_to_text(&mut self, id: ParamId, value: Normalized) -> Result<String, Error> {
        param_io::declared(self, "value_to_text", id)?;
        param_io::value_to_text(self, id, value)
    }

    fn text_to_value(&mut self, id: ParamId, text: &str) -> Result<Normalized, Error> {
        param_io::declared(self, "text_to_value", id)?;
        param_io::text_to_value(self, id, text)
    }

    fn plugin_id(&self) -> PluginId {
        plugin_id(self.class_id())
    }

    fn name(&self) -> &str {
        &self.class_info().name
    }

    fn vendor(&self) -> Option<&str> {
        non_blank(self.class_info().vendor.as_str())
    }

    fn version(&self) -> Option<&str> {
        non_blank(self.class_info().version.as_str())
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
        notices::raised(self.take_notices())
    }

    fn finish_take(&mut self, _: &mut PendingNotices) -> Edits {
        edits::take(self)
    }

    /// VST 3 has no list of port configurations.
    fn port_configs(&mut self) -> Result<Vec<PortConfig>, Error> {
        Ok(Vec::new())
    }

    fn current_port_config(&mut self) -> Result<Option<PortConfigId>, Error> {
        Ok(None)
    }

    fn select_port_config(&mut self, _: PortConfigId) -> Result<(), Error> {
        Err(Error::new(
            ErrorKind::Unsupported,
            "select_port_config: a VST 3 plugin has no port configurations",
        ))
    }

    fn note_names(&mut self) -> Result<Vec<NoteName>, Error> {
        let inputs = ports::events(self, Direction::Input)?;
        note_names::note_names(self, &inputs)
    }

    fn programs(&mut self) -> Result<Vec<ProgramList>, Error> {
        programs::programs(self)
    }

    fn compatible_param(
        &mut self,
        replaced: &PluginId,
        param: ParamId,
    ) -> Result<Option<ParamId>, Error> {
        let PluginId::Vst3(uid) = replaced else {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                format!("compatible_param: {replaced} is not a VST 3 plugin"),
            ));
        };
        let class = ClassId::from_be_bytes(*uid.as_bytes());
        self.remap_param()
            .ok_or_else(not_said)?
            .compatible_param(&class, param)
            .map_err(|e| error_map::vst3("compatible_param", e))
    }

    fn control_pages(&mut self) -> Result<Vec<ControlPage>, Error> {
        control_pages::control_pages(self)
    }

    fn load_preset(&mut self, _: &PresetLocation, _: Option<&str>) -> Result<(), Error> {
        Err(presets::unsupported())
    }

    fn set_track(&mut self, track: &TrackInfo) -> Result<(), Error> {
        track::set(self, track)
    }

    /// VST 3 has no way to ask a plugin for its items.
    fn menu_items(&mut self, _: Option<ParamId>, _: u64) -> Result<Vec<MenuItem>, Error> {
        Ok(Vec::new())
    }

    fn run_menu_item(&mut self, action: MenuAction, _: &Menus) -> Result<(), Error> {
        menu::run(self, action)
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
            .map(crate::vst3::closed_answer)
            .map_err(|failed| {
                let (plugin, error) = failed.into_parts();
                Failed::new(
                    Loaded::Vst3(plugin),
                    error_map::vst3("close: the plugin was not closed", error),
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
