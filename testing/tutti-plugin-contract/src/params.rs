//! The cases of `Plugin::params`: what a plugin declares of its parameters before it is activated.

use tutti_plugin_types::{ParamFlags, ParamId, ParamInfo};

use crate::Format;
use crate::cases::{Case, CaseContext, chain, close, configure, load, trigger_plugin};
use crate::ids::Ids;
use crate::spec::{self, Param, trigger};

/// The parameter cases that apply to `format`.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let common: [(&'static str, Case); 3] = [
        (
            "bypass_enum_and_periodic_are_told",
            bypass_enum_and_periodic_are_told,
        ),
        ("params_are_the_test_plugins", params_are_the_test_plugins),
        (
            "unreadable_param_is_an_error_at_its_position",
            unreadable_param_is_an_error_at_its_position,
        ),
    ];
    let only: Vec<(&'static str, Case)> = match format {
        Format::Clap => vec![],
        // Only VST 3 can answer a plain conversion that ignores the steps: CLAP declares the span itself.
        Format::Vst3 => vec![(
            "steps_are_the_step_count_not_the_conversion",
            steps_are_the_step_count_not_the_conversion,
        )],
        Format::Au => vec![],
    };
    // Apple's interface has no bypass or periodic flag.
    common
        .into_iter()
        .chain(only)
        .filter(|(name, _)| format != Format::Au || *name != "bypass_enum_and_periodic_are_told")
        .collect()
}

/// `info` is parameter `expected`: id, name, group, range ends and steps, flags, and the default to the digits a plain
/// conversion through a plugin's own normalized default can keep.
fn assert_param(format: Format, info: &ParamInfo, expected: &Param) {
    let name = expected.name;
    let id = Ids::of(format).host_id(ParamId::new(expected.id));
    assert_eq!(info.id(), id, "{name}: id");
    assert_eq!(info.name(), expected.name, "{name}: name");
    assert_eq!(info.group(), expected.group, "{name}: group");
    let range = info.range();
    assert_eq!((range.start(), range.end()), expected.ends, "{name}: ends");
    assert_eq!(
        range.steps().map(std::num::NonZeroU32::get),
        expected.steps,
        "{name}: steps"
    );
    assert_eq!(info.flags(), spec::flags(format, expected), "{name}: flags");
    // An Audio Unit's values are `f32`s.
    let default = match format {
        Format::Clap | Format::Vst3 => expected.default,
        Format::Au => f64::from(expected.default as f32),
    };
    assert!(
        (info.default_value() - default).abs() <= 1e-9 * default.abs().max(1.0),
        "{name}: default {} is not {}",
        info.default_value(),
        expected.default
    );
}

fn params_of(plugin: &mut crate::hosting::Plugin) -> Vec<ParamInfo> {
    let answered = plugin.params().unwrap_or_else(|e| panic!("params: {e}"));
    answered
        .into_iter()
        .map(|param| param.unwrap_or_else(|e| panic!("a parameter: {}", chain(&e))))
        .collect()
}

/// Every parameter, in the plugin's order: id, name, group path (CLAP `Voices/Filter` and VST 3's unit chain are one
/// `["Voices", "Filter"]`), range, steps, default and flags (read-only `Meter`, hidden `Hidden`, automatable `Gain`).
fn params_are_the_test_plugins(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let params = params_of(&mut plugin);
    assert_eq!(params.len(), spec::PARAMS.len(), "{params:?}");
    for (info, expected) in params.iter().zip(&spec::PARAMS) {
        assert_param(context.format, info, expected);
    }
    close(plugin);
}

/// A parameter the layer cannot read is an error at its position in the plugin's own list, saying why, and every other
/// position holds its parameter.
fn unreadable_param_is_an_error_at_its_position(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    configure(&mut plugin, spec::script::MALFORMED_PARAM);
    let answered = plugin.params().unwrap_or_else(|e| panic!("params: {e}"));
    assert_eq!(answered.len(), spec::PARAMS.len(), "{answered:?}");
    for (index, (item, expected)) in answered.iter().zip(&spec::PARAMS).enumerate() {
        if expected.name == "Mode" {
            assert_eq!(index, 1);
            let Err(error) = item else {
                panic!("an unreadable parameter: {item:?}");
            };
            let reason = chain(error);
            assert!(reason.starts_with("params: parameter 1 "), "{reason}");
            assert!(
                reason.contains(spec::unreadable_param_cause(context.format)),
                "{reason}"
            );
        } else {
            let info = item
                .as_ref()
                .unwrap_or_else(|e| panic!("parameter {index}: {}", chain(e)));
            assert_param(context.format, info, expected);
        }
    }
    close(plugin);
}

/// Where a plugin answers the identity for the plain value of a stepped parameter, the steps are still its declared
/// step count: the range is what it answered, the steps are never derived from it.
fn steps_are_the_step_count_not_the_conversion(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    configure(&mut plugin, spec::script::IDENTITY_PLAIN);
    let params = params_of(&mut plugin);
    for (info, expected) in params.iter().zip(&spec::PARAMS) {
        let stepped = spec::IDENTITY_STEPPED.iter().find(|p| p.id == expected.id);
        assert_param(context.format, info, stepped.unwrap_or(expected));
    }
    close(plugin);
}

/// CLAP's `IS_BYPASS`, `IS_ENUM` and `IS_PERIODIC` and VST 3's `kIsBypass`, `kIsList` and `kIsWrapAround` are the
/// layer's `BYPASS`, `ENUM` and `PERIODIC`.
fn bypass_enum_and_periodic_are_told(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::EXTRA_FLAGS);
    let params = params_of(&mut plugin);
    assert_eq!(
        params[1].flags(),
        ParamFlags::AUTOMATABLE | ParamFlags::BYPASS | ParamFlags::ENUM | ParamFlags::PERIODIC
    );
    close(plugin);
}
