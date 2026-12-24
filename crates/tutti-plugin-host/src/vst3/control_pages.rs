//! VST 3's representation for a remote of eight cells (`ivstrepresentation.h`).

use tutti_plugin_types::{ControlPage, Error, ParamId};
use tutti_vst3::{LayerKind, Main, Plugin, RepresentationCell, RepresentationInfo};

use crate::control_pages::KNOBS;
use crate::vst3::error_map;

pub(crate) fn control_pages<S: Main>(plugin: &mut Plugin<S>) -> Result<Vec<ControlPage>, Error> {
    let Some(view) = plugin.xml_representation() else {
        return Ok(Vec::new());
    };
    for remote in [
        RepresentationInfo::generic(KNOBS),
        RepresentationInfo::quick_controls(),
    ] {
        let representation = view.read(&remote).map_err(|e| {
            error_map::vst3("control_pages: the plugin's pages could not be read", e)
        })?;
        let Some(representation) = representation else {
            continue;
        };
        return Ok(representation
            .pages
            .into_iter()
            .map(|page| ControlPage {
                name: page.name,
                params: page.cells.iter().map(knob).collect(),
                ..ControlPage::default()
            })
            .collect());
    }
    Ok(Vec::new())
}

/// The parameter of the first control in `cell`.
fn knob(cell: &RepresentationCell) -> Option<ParamId> {
    cell.layers
        .iter()
        .filter(|layer| layer.kind.is_some_and(LayerKind::is_control))
        .find_map(|layer| layer.param)
}
