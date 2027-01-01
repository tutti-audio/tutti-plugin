//! A preset the plugin loads itself (`preset-load.h`): what `load_preset` does to the values, and the notices that say
//! how it went. VST 3 has no such call.

use tutti_plugin_types::{ErrorKind, Notice, ParamChange, PresetLocation};
use tutti_shared_plugin::transcript::{self, Saved};

use crate::Format;
use crate::cases::{Case, CaseContext, close, deactivate, load, trigger_plugin};
use crate::events::{n, run, start};
use crate::process::{end, layout, setup};
use crate::spec::{STATE_VALUES, id, preset, trigger};

pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        Format::Clap => vec![
            ("a_preset_is_loaded_and_the_plugin_says_so", loaded),
            ("a_preset_replaces_a_waiting_value", replaces),
            (
                "a_preset_of_an_inactive_plugin_drops_what_was_left_pending",
                an_inactive_load_drops_what_was_left_pending,
            ),
            (
                "a_failed_preset_says_why_and_keeps_the_waiting_values",
                failed,
            ),
            ("of_many_reports_of_presets_the_last_of_each_is_kept", many),
            ("a_plugin_that_loads_no_preset_is_unsupported", no_extension),
        ],
        Format::Vst3 => vec![("a_vst3_plugin_loads_no_preset_itself", unsupported)],
        Format::Au => vec![
            ("a_factory_preset_is_loaded_active_or_not", factory),
            ("a_preset_file_is_loaded_active_or_not", preset_file),
            ("a_preset_replaces_a_waiting_value", replaces_waiting),
            (
                "a_preset_that_cannot_be_loaded_is_an_error_that_names_the_call",
                not_loaded,
            ),
        ],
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

fn an_inactive_load_drops_what_was_left_pending(context: &CaseContext<'_>) {
    let gain = tutti_plugin_types::ParamId::new(id::GAIN);
    let (mut controller, processor) = start(context, 0);
    controller.set(gain, n(0.25)).expect("a value");
    let mut plugin = deactivate(controller, processor);
    plugin.load_preset(file(), None).expect("loaded");
    assert_eq!(plugin.value(gain).expect("a value"), n(preset::GAIN));
    let (mut controller, mut processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    run(&mut processor);
    assert_eq!(controller.value(gain).expect("a value"), n(preset::GAIN));
    end(controller, processor);
}

/// The plugin echoes the location and the key it is given, so the notice shows what reached it.
fn loaded(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    plugin.take_notices();
    plugin.load_preset(file(), None).expect("loaded");
    let notices = plugin.take_notices();
    assert!(
        notices.contains(&Notice::ParamsChanged {
            values: true,
            info: false
        }),
        "{notices:?}"
    );
    assert_eq!(about_presets(notices), [loaded_notice(file(), None)]);
    let layout = layout(context, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    let gain = tutti_plugin_types::ParamId::new(id::GAIN);
    assert_eq!(controller.value(gain).expect("a value"), n(preset::GAIN));
    controller
        .load_preset(PresetLocation::Plugin, Some("pad"))
        .expect("loaded");
    assert_eq!(
        about_presets(controller.take_notices()),
        [loaded_notice(PresetLocation::Plugin, Some("pad"))]
    );
    close(deactivate(controller, processor));
}

/// A value set and not yet given to the plugin is older than the preset, and is not given after it.
fn replaces(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = tutti_plugin_types::ParamId::new(id::GAIN);
    controller.set(gain, n(0.25)).expect("a value");
    controller.load_preset(file(), None).expect("loaded");
    assert_eq!(controller.pending(), []);
    assert_eq!(controller.value(gain).expect("a value"), n(preset::GAIN));
    run(&mut processor);
    assert_eq!(controller.value(gain).expect("a value"), n(preset::GAIN));
    end(controller, processor);
}

fn failed(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = tutti_plugin_types::ParamId::new(id::GAIN);
    controller.set(gain, n(0.25)).expect("a value");
    let error = controller
        .load_preset(file(), Some(preset::REFUSED))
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

fn many(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    plugin.take_notices();
    plugin
        .load_preset(file(), Some(preset::MANY))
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

fn no_extension(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::NO_PRESET_LOAD);
    let error = plugin.load_preset(file(), None).expect_err("no extension");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    close(plugin);
}

fn unsupported(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let error = plugin.load_preset(file(), None).expect_err("VST 3");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    let layout = layout(context, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    let gain = tutti_plugin_types::ParamId::new(id::GAIN);
    controller.set(gain, n(0.25)).expect("a value");
    let error = controller.load_preset(file(), None).expect_err("VST 3");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert_eq!(controller.pending(), [(gain, n(0.25))]);
    close(deactivate(controller, processor));
}

/// An `.aupreset` file is a unit's state: this one holds the test plugin's own, with `Gain` at the preset's value.
fn aupreset() -> tempfile::NamedTempFile {
    let mut values = STATE_VALUES;
    values[id::GAIN as usize] = preset::GAIN;
    let blob = transcript::encode(&Saved {
        values,
        ..Saved::default()
    });
    let file = tempfile::Builder::new()
        .suffix(".aupreset")
        .tempfile()
        .expect("a temporary file");
    std::fs::write(file.path(), crate::au::property_list(&blob)).expect("the preset is written");
    file
}

/// The factory preset `0` sets `Gain`, before activation and on an active plugin, and the app is told that values
/// changed.
fn factory(context: &CaseContext<'_>) {
    let gain = tutti_plugin_types::ParamId::new(id::GAIN);
    let mut plugin = load(context);
    plugin
        .load_preset(PresetLocation::Plugin, Some("0"))
        .expect("loaded");
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    assert_eq!(controller.value(gain).expect("a value"), n(preset::GAIN));
    end(controller, processor);

    let (mut controller, mut processor) = start(context, 0);
    let _ = controller.take_notices();
    controller
        .load_preset(PresetLocation::Plugin, Some("0"))
        .expect("loaded");
    run(&mut processor);
    assert_eq!(controller.value(gain).expect("a value"), n(preset::GAIN));
    let notices = controller.take_notices();
    assert!(
        notices
            .iter()
            .any(|n| matches!(n, Notice::ParamsChanged { values: true, .. })),
        "{notices:?}"
    );
    end(controller, processor);
}

fn preset_file(context: &CaseContext<'_>) {
    let file = aupreset();
    let location = PresetLocation::File(file.path().into());
    let gain = tutti_plugin_types::ParamId::new(id::GAIN);
    let mut plugin = load(context);
    plugin.load_preset(location.clone(), None).expect("loaded");
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    assert_eq!(controller.value(gain).expect("a value"), n(preset::GAIN));
    end(controller, processor);

    let (mut controller, mut processor) = start(context, 0);
    controller.load_preset(location, None).expect("loaded");
    run(&mut processor);
    assert_eq!(controller.value(gain).expect("a value"), n(preset::GAIN));
    end(controller, processor);
}

/// A value the processor was given and no block has brought is older than the preset, and is not given after it.
fn replaces_waiting(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = tutti_plugin_types::ParamId::new(id::GAIN);
    if context.sets_at_the_call() {
        let value = n(0.25);
        processor
            .set_value(ParamChange { id: gain, value })
            .expect("a value");
    } else {
        controller.set(gain, n(0.25)).expect("a value");
    }
    controller
        .load_preset(PresetLocation::Plugin, Some("0"))
        .expect("loaded");
    run(&mut processor);
    assert_eq!(controller.value(gain).expect("a value"), n(preset::GAIN));
    end(controller, processor);
}

fn not_loaded(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, 0);
    let gain = tutti_plugin_types::ParamId::new(id::GAIN);
    let before = controller.value(gain).expect("a value");
    let missing = PresetLocation::File("/presets/pad.aupreset".into());
    for (location, key, kind) in [
        (PresetLocation::Plugin, Some("7"), ErrorKind::NotFound),
        (missing, None, ErrorKind::Io),
    ] {
        let error = controller
            .load_preset(location, key)
            .expect_err("no such preset");
        assert_eq!(error.kind(), kind, "{error}");
        assert!(error.reason().starts_with("load_preset: "), "{error}");
    }
    assert_eq!(controller.value(gain).expect("a value"), before);
    end(controller, processor);
}
