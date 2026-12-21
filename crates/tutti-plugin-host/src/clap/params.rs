use std::collections::HashSet;
use std::num::NonZeroU32;

use tutti_clap::{Inactive, ParamInfo as Declared, ParamInfoFlags, Plugin};
use tutti_plugin_types::{Error, ErrorKind, ParamFlags, ParamInfo};

use crate::convert::{self, Listing};
use crate::error_map;

/// The plugin's parameters in its order. One that cannot be read is skipped: a parameter is named by its id, never
/// by its position.
pub(crate) fn params(plugin: &mut Plugin<Inactive>) -> Listing<ParamInfo> {
    let mut listing = Listing::default();
    let Some(view) = plugin.params() else {
        return listing;
    };
    let mut seen = HashSet::new();
    for (index, item) in view.iter().enumerate() {
        let info = item
            .map_err(|e| error_map::clap(format!("params: parameter {index} could not be read"), e))
            .and_then(|declared| describe(index, &declared, &mut seen));
        listing.push(index, info);
    }
    listing
}

/// One parameter: a stepped one has `max - min` steps, which must be a whole number, and the module path is its group.
fn describe(
    index: usize,
    declared: &Declared,
    seen: &mut HashSet<u32>,
) -> Result<ParamInfo, Error> {
    if !seen.insert(declared.id.get()) {
        return Err(Error::new(
            ErrorKind::Malformed,
            format!(
                "params: parameter {index} `{}` has the id {} of an earlier parameter",
                declared.name,
                declared.id.get()
            ),
        ));
    }
    let steps = if declared.flags.contains(ParamInfoFlags::IS_STEPPED) {
        steps(index, declared)?
    } else {
        None
    };
    convert::param_info(
        "params",
        convert::Declared {
            index,
            id: declared.id,
            name: declared.name.clone(),
            group: module_path(&declared.module),
            ends: (declared.min_value, declared.max_value),
            steps,
            default: declared.default_value,
            flags: flags(declared.flags),
        },
    )
}

/// The steps of a stepped parameter: its span `max - min`, which must be a whole number from 1 to `u32::MAX`; a span of
/// 0 is one value and has none.
fn steps(index: usize, declared: &Declared) -> Result<Option<NonZeroU32>, Error> {
    let span = declared.max_value - declared.min_value;
    if span == 0.0 {
        return Ok(None);
    }
    let whole = span.fract() == 0.0 && (1.0..=f64::from(u32::MAX)).contains(&span);
    // `span` is a whole number in `1..=u32::MAX` when `whole`, so the conversion is exact.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let steps = whole.then_some(span as u32).and_then(NonZeroU32::new);
    steps.map(Some).ok_or_else(|| {
        Error::new(
            ErrorKind::Malformed,
            format!(
                "params: parameter {index} `{}` is stepped over {span}, which is not a whole number of steps",
                declared.name
            ),
        )
    })
}

/// A group path from a module path: the names between its `/`s, outermost first. An empty name (a leading, trailing
/// or doubled `/`) names no group and is not one.
fn module_path(module: &str) -> Vec<String> {
    module
        .split('/')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The six flags both formats share.
fn flags(flags: ParamInfoFlags) -> ParamFlags {
    [
        (ParamInfoFlags::IS_AUTOMATABLE, ParamFlags::AUTOMATABLE),
        (ParamInfoFlags::IS_READONLY, ParamFlags::READ_ONLY),
        (ParamInfoFlags::IS_HIDDEN, ParamFlags::HIDDEN),
        (ParamInfoFlags::IS_BYPASS, ParamFlags::BYPASS),
        (ParamInfoFlags::IS_ENUM, ParamFlags::ENUM),
        (ParamInfoFlags::IS_PERIODIC, ParamFlags::PERIODIC),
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
    fn a_span_of_whole_steps_is_the_step_count_and_any_other_span_is_malformed() {
        let steps = |min, max| steps(0, &stepped(min, max)).map(|n| n.map(NonZeroU32::get));
        assert_eq!(steps(1.0, 4.0).unwrap(), Some(3));
        assert_eq!(steps(2.0, 2.0).unwrap(), None);
        for (min, max) in [(0.0, 3.5), (0.0, 0.5), (0.0, 5e9)] {
            let error = steps(min, max).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Malformed, "{max}");
            assert!(
                error.reason().starts_with("params: parameter 0 `Mode`"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_module_path_is_its_names_outermost_first() {
        assert_eq!(module_path("Voices/Filter"), ["Voices", "Filter"]);
        assert_eq!(module_path("/a//b/"), ["a", "b"]);
        assert!(module_path("").is_empty());
    }

    #[test]
    fn a_second_parameter_with_an_earlier_id_is_malformed_and_a_flag_maps_to_its_own() {
        let first = Declared::new(tutti_param::ParamId::new(7), "Gain", 0.0, 1.0, 0.0)
            .with_flags(ParamInfoFlags::IS_AUTOMATABLE | ParamInfoFlags::IS_PERIODIC);
        let mut seen = HashSet::new();
        let info = describe(0, &first, &mut seen).unwrap();
        assert_eq!(info.flags(), ParamFlags::AUTOMATABLE | ParamFlags::PERIODIC);
        let error = describe(1, &first, &mut seen).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Malformed);
        assert!(
            error
                .reason()
                .starts_with("params: parameter 1 `Gain` has the id 7"),
            "{error}"
        );
    }
}
