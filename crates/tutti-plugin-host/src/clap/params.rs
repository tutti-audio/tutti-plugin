use std::num::NonZeroU32;

use tutti_clap::{Inactive, Main, ParamInfo as Declared, ParamInfoFlags, Plugin, PluginParams};
use tutti_plugin_types::{Error, ErrorKind, ParamFlags, ParamInfo};

use crate::clap::error_map;
use crate::convert;

/// The plugin's parameters in its order, one item per declared parameter: one that cannot be read is an error in its
/// place.
pub(crate) fn params(plugin: &mut Plugin<Inactive>) -> Vec<Result<ParamInfo, Error>> {
    listed(plugin.params())
}

/// [`params`] of a plugin's view, whatever state it is in.
pub(super) fn listed<S: Main>(view: Option<PluginParams<'_, S>>) -> Vec<Result<ParamInfo, Error>> {
    let Some(view) = view else {
        return Vec::new();
    };
    view.iter()
        .enumerate()
        .map(|(index, item)| {
            item.map_err(|e| {
                error_map::clap(format!("params: parameter {index} could not be read"), e)
            })
            .and_then(|declared| describe(index, &declared))
        })
        .collect()
}

/// One parameter: a stepped one has `max - min` steps, and the module path is its group.
fn describe(index: usize, declared: &Declared) -> Result<ParamInfo, Error> {
    convert::param_info(
        "params",
        convert::Declared {
            index,
            id: declared.id,
            name: declared.name.clone(),
            group: declared.module_path().map(str::to_owned).collect(),
            ends: (declared.min_value, declared.max_value),
            steps: steps(index, declared)?,
            default: declared.default_value,
            flags: flags(declared.flags),
        },
    )
}

/// The steps of a stepped parameter; `None` for a continuous one or one of a single value. A stepped parameter whose
/// ends are no integers (or whose step count does not fit) is malformed.
pub(super) fn steps(index: usize, declared: &Declared) -> Result<Option<NonZeroU32>, Error> {
    let Some(count) = declared.step_count() else {
        return Ok(None);
    };
    let count = u32::try_from(count)
        .ok()
        .filter(|_| declared.has_integer_bounds());
    count.map(NonZeroU32::new).ok_or_else(|| {
        Error::new(
            ErrorKind::Malformed,
            format!(
                "params: parameter {index} `{}` is stepped from {} to {}, which is not a whole number of steps",
                declared.name, declared.min_value, declared.max_value
            ),
        )
    })
}

/// The six flags both formats share, and CLAP's modulatable.
pub(super) fn flags(flags: ParamInfoFlags) -> ParamFlags {
    [
        (ParamInfoFlags::IS_AUTOMATABLE, ParamFlags::AUTOMATABLE),
        (ParamInfoFlags::IS_READONLY, ParamFlags::READ_ONLY),
        (ParamInfoFlags::IS_HIDDEN, ParamFlags::HIDDEN),
        (ParamInfoFlags::IS_BYPASS, ParamFlags::BYPASS),
        (ParamInfoFlags::IS_ENUM, ParamFlags::ENUM),
        (ParamInfoFlags::IS_PERIODIC, ParamFlags::PERIODIC),
        (ParamInfoFlags::IS_MODULATABLE, ParamFlags::MODULATABLE),
    ]
    .into_iter()
    .filter(|(clap, _)| flags.contains(*clap))
    .fold(ParamFlags::empty(), |all, (_, layer)| all | layer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stepped(min: f64, max: f64) -> Declared {
        Declared::new(tutti_param::ParamId::new(0), "Mode", min, max, min)
            .with_flags(ParamInfoFlags::IS_STEPPED)
    }

    #[test]
    fn a_span_of_whole_steps_is_the_step_count_and_ends_that_are_not_integers_are_malformed() {
        let steps = |min, max| steps(0, &stepped(min, max)).map(|n| n.map(NonZeroU32::get));
        assert_eq!(steps(1.0, 4.0).unwrap(), Some(3));
        assert_eq!(steps(2.0, 2.0).unwrap(), None);
        for (min, max) in [(0.0, 3.5), (0.5, 3.5), (0.0, 0.5), (0.0, 5e9)] {
            let error = steps(min, max).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Malformed, "{min}..={max}");
            assert!(
                error.reason().starts_with("params: parameter 0 `Mode`"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_flag_maps_to_its_own() {
        let declared = Declared::new(tutti_param::ParamId::new(7), "Gain", 0.0, 1.0, 0.0)
            .with_flags(
                ParamInfoFlags::IS_AUTOMATABLE
                    | ParamInfoFlags::IS_PERIODIC
                    | ParamInfoFlags::IS_MODULATABLE,
            );
        let info = describe(0, &declared).unwrap();
        assert_eq!(
            info.flags(),
            ParamFlags::AUTOMATABLE | ParamFlags::PERIODIC | ParamFlags::MODULATABLE
        );
    }
}
