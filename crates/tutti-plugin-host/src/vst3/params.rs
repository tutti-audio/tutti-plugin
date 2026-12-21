use std::num::NonZeroU32;

use tutti_plugin_types::{Error, ErrorKind, ParamFlags, ParamInfo};
use tutti_units::Normalized;
use tutti_vst3::ParamFlags as Flags;
use tutti_vst3::{Inactive, ParamInfo as Declared, Plugin};

use super::units::Units;
use crate::convert::{self, Listing};
use crate::error_map;

/// The plugin's parameters in the controller's order. One that cannot be read is skipped: a parameter is named by its
/// id, never by its position.
///
/// The plain range is what the controller answers for the normalized values 0 and 1, and the default is its plain value
/// at the declared normalized default (the start of the range when the plugin declares none). A parameter whose plain
/// value falls as it rises (`plain(0) > plain(1)`) has its ends in order: the range is `plain(1)..=plain(0)`.
pub(crate) fn params(plugin: &mut Plugin<Inactive>) -> Listing<ParamInfo> {
    let mut listing = Listing::default();
    let units = Units::read(plugin);
    let Some(view) = plugin.params() else {
        return listing;
    };
    for (index, item) in view.iter().enumerate() {
        let info = item
            .map_err(|e| error_map::vst3(format!("params: parameter {index} could not be read"), e))
            .and_then(|declared| {
                let plain = |at: Normalized| {
                    view.to_plain(declared.id, at).map_err(|e| {
                        error_map::vst3(
                            format!(
                                "params: parameter {index} `{}`'s plain value could not be read",
                                declared.title
                            ),
                            e,
                        )
                    })
                };
                let ends = (plain(Normalized::MIN)?, plain(Normalized::MAX)?);
                let default = match declared.default {
                    Some(at) => plain(at)?,
                    None => ends.0.min(ends.1),
                };
                describe(index, &declared, ends, default, units.group(declared.unit))
            });
        listing.push(index, info);
    }
    listing
}

fn describe(
    index: usize,
    declared: &Declared,
    ends: (f64, f64),
    default: f64,
    group: Result<Vec<String>, String>,
) -> Result<ParamInfo, Error> {
    let group = group.map_err(|what| {
        Error::new(
            ErrorKind::Malformed,
            format!("params: parameter {index} `{}` {what}", declared.title),
        )
    })?;
    convert::param_info(
        "params",
        convert::Declared {
            index,
            id: declared.id,
            name: declared.title.clone(),
            group,
            ends: (ends.0.min(ends.1), ends.0.max(ends.1)),
            steps: NonZeroU32::new(declared.step_count),
            default,
            flags: flags(declared.flags),
        },
    )
}

/// The six flags both formats share. A program-change parameter has no flag of its own here.
fn flags(flags: Flags) -> ParamFlags {
    [
        (Flags::CAN_AUTOMATE, ParamFlags::AUTOMATABLE),
        (Flags::IS_READ_ONLY, ParamFlags::READ_ONLY),
        (Flags::IS_HIDDEN, ParamFlags::HIDDEN),
        (Flags::IS_BYPASS, ParamFlags::BYPASS),
        (Flags::IS_LIST, ParamFlags::ENUM),
        (Flags::IS_WRAP_AROUND, ParamFlags::PERIODIC),
    ]
    .into_iter()
    .filter(|(vst3, _)| flags.contains(*vst3))
    .fold(ParamFlags::empty(), |all, (_, layer)| all | layer)
}
