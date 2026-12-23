//! A preset the plugin loads itself (`preset-load.h`): what `load_preset` does to the values, and the notices that say
//! how it went. VST 3 has no such call.

use tutti_plugin_types::{ErrorKind, Notice, PresetLocation};

use crate::Format;
use crate::cases::{Case, Ctx, close, deactivate, load, trigger_plugin};
use crate::events::{n, run, start};
use crate::process::{end, layout, setup};
use crate::spec::{id, preset, trigger};

pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        Format::Clap => vec![
            ("a_preset_is_loaded_and_the_plugin_says_so", loaded),
            ("a_preset_replaces_a_waiting_value", replaces),
            (
                "a_failed_preset_says_why_and_keeps_the_waiting_values",
                failed,
            ),
            ("of_many_reports_of_presets_the_last_of_each_is_kept", many),
            ("a_plugin_that_loads_no_preset_is_unsupported", no_extension),
        ],
        Format::Vst3 => vec![("a_vst3_plugin_loads_no_preset_itself", unsupported)],
    }
}

fn file() -> PresetLocation {
    PresetLocation::File("/presets/pad.fxp".into())
}

/// The notices of presets among `notices`.
fn about_presets(notices: Vec<Notice>) -> Vec<Notice> {
    notices
        .into_iter()
        .filter(|n| matches!(n, Notice::PresetLoaded { .. } | Notice::PresetFailed { .. }))
        .collect()
}

fn loaded_notice(location: PresetLocation, key: Option<&str>) -> Notice {
    Notice::PresetLoaded {
        location,
        key: key.map(String::from),
    }
}

/// The plugin echoes the location and the key it is given, so the notice shows what reached it.
fn loaded(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    plugin.take_notices();
    plugin.load_preset(&file(), None).expect("loaded");
    let notices = plugin.take_notices();
    assert!(
        notices.contains(&Notice::ParamsChanged {
            values: true,
            info: false
        }),
        "{notices:?}"
    );
    assert_eq!(about_presets(notices), [loaded_notice(file(), None)]);
    let layout = layout(ctx, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    let gain = tutti_plugin_types::ParamId::new(id::GAIN);
    assert_eq!(controller.value(gain).expect("a value"), n(preset::GAIN));
    controller
        .load_preset(&PresetLocation::Plugin, Some("pad"))
        .expect("loaded");
    assert_eq!(
        about_presets(controller.take_notices()),
        [loaded_notice(PresetLocation::Plugin, Some("pad"))]
    );
    close(deactivate(controller, processor));
}

/// A value set and not yet given to the plugin is older than the preset, and is not given after it.
fn replaces(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start(ctx, 0);
    let gain = tutti_plugin_types::ParamId::new(id::GAIN);
    controller.set(gain, n(0.25)).expect("a value");
    controller.load_preset(&file(), None).expect("loaded");
    assert_eq!(controller.pending(), []);
    assert_eq!(controller.value(gain).expect("a value"), n(preset::GAIN));
    run(&mut processor);
    assert_eq!(controller.value(gain).expect("a value"), n(preset::GAIN));
    end(controller, processor);
}

fn failed(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start(ctx, 0);
    let gain = tutti_plugin_types::ParamId::new(id::GAIN);
    controller.set(gain, n(0.25)).expect("a value");
    let error = controller
        .load_preset(&file(), Some(preset::REFUSED))
        .expect_err("refused");
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert_eq!(controller.pending(), [(gain, n(0.25))]);
    assert_eq!(
        about_presets(controller.take_notices()),
        [Notice::PresetFailed {
            location: file(),
            key: Some(preset::REFUSED.into()),
            os_error: Some(preset::OS_ERROR),
            message: Some(preset::MESSAGE.into()),
        }]
    );
    run(&mut processor);
    assert_eq!(controller.value(gain).expect("a value"), n(0.25));
    end(controller, processor);
}

fn many(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    plugin.take_notices();
    plugin
        .load_preset(&file(), Some(preset::MANY))
        .expect("loaded");
    assert_eq!(
        about_presets(plugin.take_notices()),
        [
            loaded_notice(file(), Some(preset::MANY)),
            Notice::PresetFailed {
                location: file(),
                key: Some("second".into()),
                os_error: None,
                message: None,
            },
        ]
    );
    close(plugin);
}

fn no_extension(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    trigger_plugin(&mut plugin, 0, trigger::NO_PRESET_LOAD);
    let error = plugin.load_preset(&file(), None).expect_err("no extension");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    close(plugin);
}

fn unsupported(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    let error = plugin.load_preset(&file(), None).expect_err("VST 3");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    let layout = layout(ctx, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    let gain = tutti_plugin_types::ParamId::new(id::GAIN);
    controller.set(gain, n(0.25)).expect("a value");
    let error = controller.load_preset(&file(), None).expect_err("VST 3");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(controller.pending(), [(gain, n(0.25))]);
    close(deactivate(controller, processor));
}
