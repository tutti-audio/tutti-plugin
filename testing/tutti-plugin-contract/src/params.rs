//! The cases of `Plugin::params`: what a plugin declares of its parameters before it is activated.

use tutti_plugin_types::ParamInfo;

use crate::Format;
use crate::capture::capture;
use crate::cases::{Case, Ctx, close, configure, load};
use crate::spec::{self, Param};

/// The parameter cases that apply to `format`.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let common: [(&'static str, Case); 2] = [
        ("params_are_the_witnesss", params_are_the_witnesss),
        (
            "unreadable_param_is_skipped_and_reported",
            unreadable_param_is_skipped_and_reported,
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
fn assert_param(info: &ParamInfo, expected: &Param) {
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
    assert_eq!(info.flags(), expected.flags, "{name}: flags");
    assert!(
        (info.default() - expected.default).abs() <= 1e-9 * expected.default.abs().max(1.0),
        "{name}: default {} is not {}",
        info.default(),
        expected.default
    );
}

fn params_of(plugin: &mut tutti_plugin_host::Plugin) -> Vec<ParamInfo> {
    plugin.params().unwrap_or_else(|e| panic!("params: {e}"))
}

/// Every parameter, in the plugin's order: id, name, group path (CLAP `Voices/Filter` and VST 3's unit chain are one
/// `["Voices", "Filter"]`), range, steps, default and flags (read-only `Meter`, hidden `Hidden`, automatable `Gain`).
fn params_are_the_witnesss(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    let params = params_of(&mut plugin);
    assert_eq!(params.len(), spec::PARAMS.len(), "{params:?}");
    for (info, expected) in params.iter().zip(&spec::PARAMS) {
        assert_param(info, expected);
    }
    close(plugin);
}

/// A parameter the layer cannot read is skipped, the rest are kept in order, and the skip is one event naming the call
/// and the parameter's index in the plugin's own list.
fn unreadable_param_is_skipped_and_reported(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    configure(&mut plugin, spec::script::MALFORMED_PARAM);
    let (params, events) = capture(|| params_of(&mut plugin));
    let kept: Vec<&Param> = spec::PARAMS.iter().filter(|p| p.name != "Mode").collect();
    assert_eq!(params.len(), kept.len(), "{params:?}");
    for (info, expected) in params.iter().zip(kept) {
        assert_param(info, expected);
    }
    assert_eq!(
        events.len(),
        1,
        "one skipped parameter, one event: {events:?}"
    );
    let event = &events[0];
    assert_eq!(event.level, tracing::Level::WARN);
    assert_eq!(event.field("call"), Some("\"params\""), "{event:?}");
    assert_eq!(event.field("skipped"), Some("1"), "{event:?}");
    let reason = event.field("reason").unwrap_or_default();
    assert!(reason.starts_with("params: parameter 1 "), "{event:?}");
    assert!(
        reason.contains(spec::unreadable_param_cause(ctx.format)),
        "{event:?}"
    );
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
        assert_param(info, stepped.unwrap_or(expected));
    }
    close(plugin);
}
