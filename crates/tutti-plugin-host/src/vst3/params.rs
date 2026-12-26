use std::num::NonZeroU32;

use tutti_plugin_types::{Error, ParamFlags, ParamInfo};
use tutti_vst3::ParamFlags as Flags;
use tutti_vst3::{
    Inactive, Main, ParamInfo as Declared, Plugin, PluginParams, PluginUnits, UnitInfo, UnitTree,
};

use crate::convert;
use crate::vst3::error_map;

/// The plugin's parameters in the controller's order, one item per declared parameter: one that
/// cannot be read is an error in its place.
///
/// The plain range is what the controller answers for the normalized values 0 and 1, the lesser
/// first, and the default is its plain value at the declared normalized default (the start of the
/// range when the plugin declares none).
pub(crate) fn params(plugin: &mut Plugin<Inactive>) -> Vec<Result<ParamInfo, Error>> {
    let units = units(plugin.units());
    listed(plugin.params(), &units)
}

/// The unit tree a plugin's view lists.
pub(super) fn units<S: Main>(view: Option<PluginUnits<'_, S>>) -> UnitTree {
    // A unit the controller cannot describe is left out, and a parameter in it cannot be placed. With no `IUnitInfo`
    // the tree is empty and only the root has a path.
    view.map(|view| readable_units(&view).collect())
        .unwrap_or_default()
}

/// The units the controller can describe, in the plugin's order.
pub(super) fn readable_units<S: Main>(view: &PluginUnits<'_, S>) -> impl Iterator<Item = UnitInfo> {
    view.units().enumerate().filter_map(|(index, unit)| {
        unit.inspect_err(|error| {
            tracing::debug!(unit_index = index, %error, "a unit could not be read");
        })
        .ok()
    })
}

/// [`params`] of a plugin's view, whatever state it is in.
pub(super) fn listed<S: Main>(
    view: Option<PluginParams<'_, S>>,
    units: &UnitTree,
) -> Vec<Result<ParamInfo, Error>> {
    let Some(view) = view else {
        return Vec::new();
    };
    view.iter()
        .enumerate()
        .map(|(index, item)| {
            item.map_err(|e| {
                error_map::vst3(format!("params: parameter {index} could not be read"), e)
            })
            .and_then(|declared| {
                let failed = |what: &str, e| {
                    error_map::vst3(
                        format!("params: parameter {index} `{}`'s {what}", declared.title),
                        e,
                    )
                };
                let range = view
                    .plain_range(declared.id)
                    .map_err(|e| failed("plain range could not be read", e))?;
                let default = match declared.default {
                    Some(at) => view
                        .to_plain(declared.id, at)
                        .map_err(|e| failed("plain value could not be read", e))?,
                    None => *range.start(),
                };
                let group = match declared.unit {
                    None => Vec::new(),
                    Some(unit) => units
                        .path(unit)
                        .map_err(|e| failed("unit could not be placed", e))?
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                };
                describe(index, &declared, range.into_inner(), default, group)
            })
        })
        .collect()
}

fn describe(
    index: usize,
    declared: &Declared,
    ends: (f64, f64),
    default: f64,
    group: Vec<String>,
) -> Result<ParamInfo, Error> {
    convert::param_info(
        "params",
        convert::Declared {
            index,
            id: declared.id,
            name: declared.title.clone(),
            group,
            ends,
            steps: NonZeroU32::new(declared.step_count),
            default,
            flags: flags(declared.flags),
        },
    )
}

/// The six flags both formats share. A program-change parameter has no flag of its own here.
/// `kIsHidden` implies `kIsReadOnly` (`ivsteditcontroller.h`), so a hidden parameter is read-only
/// whether or not the plugin says so.
pub(super) fn flags(flags: Flags) -> ParamFlags {
    [
        (Flags::CAN_AUTOMATE, ParamFlags::AUTOMATABLE),
        (Flags::IS_READ_ONLY, ParamFlags::READ_ONLY),
        (
            Flags::IS_HIDDEN,
            ParamFlags::HIDDEN.union(ParamFlags::READ_ONLY),
        ),
        (Flags::IS_BYPASS, ParamFlags::BYPASS),
        (Flags::IS_LIST, ParamFlags::ENUM),
        (Flags::IS_WRAP_AROUND, ParamFlags::PERIODIC),
    ]
    .into_iter()
    .filter(|(vst3, _)| flags.contains(*vst3))
    .fold(ParamFlags::empty(), |all, (_, layer)| all | layer)
}
