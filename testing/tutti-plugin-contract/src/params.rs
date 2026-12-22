//! The cases of `Plugin::params`: what a plugin declares of its parameters before it is activated.

use tutti_plugin_types::{ParamFlags, ParamInfo};

use crate::Format;
use crate::cases::{Case, Ctx, chain, close, configure, cue_plugin, load};
use crate::spec::{self, Param, cue};

/// The parameter cases that apply to `format`.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let common: [(&'static str, Case); 3] = [
        (
            "bypass_enum_and_periodic_are_told",
            bypass_enum_and_periodic_are_told,
        ),
        ("params_are_the_witnesss", params_are_the_witnesss),
        (
            "unreadable_param_is_an_error_at_its_position",
            unreadable_param_is_an_error_at_its_position,
        ),
    ];
    let only: Vec<(&'static str, Case)> = match format {
        #[cfg(feature = "clap")]
        Format::Clap => vec![],
        // Only VST 3 can answer a plain conversion that ignores the steps: CLAP declares the span itself.
        #[cfg(feature = "vst3")]
        Format::Vst3 => vec![(
            "steps_are_the_step_count_not_the_conversion",
            steps_are_the_step_count_not_the_conversion,
        )],
    };
    common.into_iter().chain(only).collect()
}

/// `info` is parameter `expected`: id, name, group, range ends and steps, flags, and the default to the digits a plain
/// conversion through a plugin's own normalized default can keep.
fn assert_param(format: Format, info: &ParamInfo, expected: &Param) {
    let name = expected.name;
    assert_eq!(info.id().get(), expected.id, "{name}: id");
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
    assert!(
        (info.default() - expected.default).abs() <= 1e-9 * expected.default.abs().max(1.0),
        "{name}: default {} is not {}",
        info.default(),
        expected.default
    );
}

fn params_of(plugin: &mut tutti_plugin_host::Plugin) -> Vec<ParamInfo> {
    let answered = plugin.params().unwrap_or_else(|e| panic!("params: {e}"));
    answered
        .into_iter()
        .map(|param| param.unwrap_or_else(|e| panic!("a parameter: {}", chain(&e))))
        .collect()
}

/// Every parameter, in the plugin's order: id, name, group path (CLAP `Voices/Filter` and VST 3's unit chain are one
/// `["Voices", "Filter"]`), range, steps, default and flags (read-only `Meter`, hidden `Hidden`, automatable `Gain`).
fn params_are_the_witnesss(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    let params = params_of(&mut plugin);
    assert_eq!(params.len(), spec::PARAMS.len(), "{params:?}");
    for (info, expected) in params.iter().zip(&spec::PARAMS) {
        assert_param(ctx.format, info, expected);
    }
    close(plugin);
}

/// A parameter the layer cannot read is an error at its position in the plugin's own list, saying why, and every other
/// position holds its parameter.
fn unreadable_param_is_an_error_at_its_position(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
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
                reason.contains(spec::unreadable_param_cause(ctx.format)),
                "{reason}"
            );
        } else {
            let info = item
                .as_ref()
                .unwrap_or_else(|e| panic!("parameter {index}: {}", chain(e)));
            assert_param(ctx.format, info, expected);
        }
    }
    close(plugin);
}

/// Where a plugin answers the identity for the plain value of a stepped parameter, the steps are still its declared
/// step count: the range is what it answered, the steps are never derived from it.
#[cfg(feature = "vst3")]
fn steps_are_the_step_count_not_the_conversion(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    configure(&mut plugin, spec::script::IDENTITY_PLAIN);
    let params = params_of(&mut plugin);
    for (info, expected) in params.iter().zip(&spec::PARAMS) {
        let stepped = spec::IDENTITY_STEPPED.iter().find(|p| p.id == expected.id);
        assert_param(ctx.format, info, stepped.unwrap_or(expected));
    }
    close(plugin);
}

/// CLAP's `IS_BYPASS`, `IS_ENUM` and `IS_PERIODIC` and VST 3's `kIsBypass`, `kIsList` and `kIsWrapAround` are the
/// layer's `BYPASS`, `ENUM` and `PERIODIC`.
fn bypass_enum_and_periodic_are_told(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    cue_plugin(&mut plugin, 0, cue::EXTRA_FLAGS);
    let params = params_of(&mut plugin);
    assert_eq!(
        params[1].flags(),
        ParamFlags::AUTOMATABLE | ParamFlags::BYPASS | ParamFlags::ENUM | ParamFlags::PERIODIC
    );
    close(plugin);
}
