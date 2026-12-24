//! CLAP's parameter indication (`param-indication.h`).

use tutti_clap::{Active, AutomationState as Binding, Plugin};
use tutti_plugin_types::rgb::RGBA8;
use tutti_plugin_types::{AutomationState, ControlMapping, Error, ParamId};

use crate::automation::not_shown;
use crate::clap::error_map;

pub(crate) fn show_automation(
    plugin: &mut Plugin<Active>,
    id: ParamId,
    state: AutomationState,
    color: Option<RGBA8>,
) -> Result<(), Error> {
    let view = plugin
        .param_indication()
        .ok_or_else(|| not_shown("show_automation"))?;
    let state = match state {
        AutomationState::None => Binding::None,
        AutomationState::Present => Binding::Present,
        AutomationState::Playing => Binding::Playing,
        AutomationState::Recording => Binding::Recording,
        AutomationState::Overriding => Binding::Overriding,
    };
    view.set_automation(id, state, color)
        .map_err(|e| error_map::clap("show_automation: the plugin was not told", e))
}

pub(crate) fn show_mapping(
    plugin: &mut Plugin<Active>,
    id: ParamId,
    mapping: Option<&ControlMapping>,
) -> Result<(), Error> {
    let view = plugin
        .param_indication()
        .ok_or_else(|| not_shown("show_mapping"))?;
    view.set_mapping(
        id,
        mapping.is_some(),
        mapping.and_then(|m| m.color),
        mapping.and_then(|m| m.label.as_deref()),
        mapping.and_then(|m| m.description.as_deref()),
    )
    .map_err(|e| error_map::clap("show_mapping: the plugin was not told", e))
}
