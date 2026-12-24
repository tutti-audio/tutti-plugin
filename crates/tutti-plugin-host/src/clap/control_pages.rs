//! CLAP's remote controls (`remote-controls.h`).

use tutti_clap::{Main, Plugin};
use tutti_plugin_types::{ControlPage, ControlPageId, Error};

use crate::clap::error_map;

pub(crate) fn control_pages<S: Main>(plugin: &mut Plugin<S>) -> Result<Vec<ControlPage>, Error> {
    let Some(view) = plugin.remote_controls() else {
        return Ok(Vec::new());
    };
    view.pages()
        .enumerate()
        .map(|(index, page)| {
            let page = page.map_err(|e| {
                error_map::clap(format!("control_pages: page {index} could not be read"), e)
            })?;
            Ok(ControlPage {
                id: Some(ControlPageId::new(page.page_id.get())),
                section: page.section_name,
                name: page.page_name,
                params: page.param_ids.into(),
                is_for_preset: page.is_for_preset,
            })
        })
        .collect()
}
