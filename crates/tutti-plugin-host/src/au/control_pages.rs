//! An Audio Unit's parameters for a small control surface (`parametersForOverviewWithCount`).

use tutti_au::{Plugin, State};
use tutti_plugin_types::ControlPage;

use crate::au::params;
use crate::control_pages::KNOBS;

pub(crate) fn control_pages<S: State>(unit: &Plugin<S>) -> Vec<ControlPage> {
    let overview = unit.parameters_for_overview(KNOBS);
    let parameters = if overview.is_empty() {
        Vec::new()
    } else {
        unit.parameters()
    };
    let params: Vec<_> = overview
        .into_iter()
        .filter_map(|address| parameters.iter().find(|p| p.address() == address))
        .map(|parameter| Some(params::id(parameter)))
        .collect();
    if params.is_empty() {
        return Vec::new();
    }
    vec![ControlPage {
        params,
        ..ControlPage::default()
    }]
}
