//! A state through a `.vstpreset` file (`vstpresetfile.h`): what one instance saves, another restores.

use tutti_plugin_db::ClassUid;
use tutti_plugin_host::vstpreset;
use tutti_plugin_types::{ErrorKind, ParamId, State, StatePurpose};

use crate::cases::{Case, CaseContext, close, deactivate, load, load_single_component};
use crate::events::{n, run, start};
use crate::process::{end, layout, setup};
use crate::spec;
use crate::spec::id;

pub(crate) fn cases() -> Vec<(&'static str, Case)> {
    vec![
        (
            "a_preset_file_carries_the_state_to_a_second_plugin",
            carried,
        ),
        (
            "a_preset_file_carries_a_single_component_plugins_editor_state",
            single_component,
        ),
    ]
}

/// One object that is component and controller has both parts in the file (`vstpresetfile.cpp`).
fn single_component(context: &CaseContext<'_>) {
    let class: ClassUid = ClassUid::from(spec::SINGLE_COMPONENT);
    let mut plugin = load_single_component(context);
    plugin
        .restore(
            &State::new(0.25_f32.to_le_bytes().to_vec()),
            StatePurpose::Preset,
        )
        .expect("a restore");
    let state = plugin.save(StatePurpose::Preset).expect("a save");
    let mut file = Vec::new();
    vstpreset::write(&mut file, &class, &state).expect("written");
    close(plugin);

    let read = vstpreset::read(file.as_slice(), &class).expect("read");
    assert_eq!(
        read.controller.as_deref(),
        Some(&spec::SINGLE_CONTROLLER_STATE[..])
    );
    let mut second = load_single_component(context);
    second
        .restore(&read, StatePurpose::Preset)
        .expect("a restore");
    assert_eq!(second.save(StatePurpose::Preset).expect("a save"), state);
    close(second);
}

fn carried(context: &CaseContext<'_>) {
    let class: ClassUid = spec::class_uid(spec::VST3_COMPONENT);
    let gain = ParamId::new(id::GAIN);
    let (mut controller, mut processor) = start(context, 0);
    controller.set(gain, n(0.875)).expect("a value");
    let unsent = controller.save(StatePurpose::Preset).expect("a save");
    let error = vstpreset::write(Vec::new(), &class, &unsent).expect_err("a pending value");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    run(&mut processor);
    let state = controller.save(StatePurpose::Preset).expect("a save");
    let mut file = Vec::new();
    vstpreset::write(&mut file, &class, &state).expect("written");
    end(controller, processor);

    let read = vstpreset::read(file.as_slice(), &class).expect("read");
    assert_eq!(read, state);
    let mut second = load(context);
    second
        .restore(&read, StatePurpose::Preset)
        .expect("a restore");
    let layout = layout(context, false);
    let (mut controller, processor) = second
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    assert_eq!(controller.value(gain).expect("a value"), n(0.875));
    close(deactivate(controller, processor));
}
