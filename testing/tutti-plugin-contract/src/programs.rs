//! A plugin's programs (`ivstunits.h`): what `programs` gives, that setting a list's parameter chooses one, and the
//! notice that they changed. CLAP has none.

use tutti_plugin_types::{ErrorKind, Notice, ParamId};

use crate::cases::{
    Case, CaseContext, close, deactivate, load, trigger_controller, trigger_plugin,
};
use crate::process::{layout, setup};
use crate::spec::{id, trigger};
use crate::{Format, spec};

pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> =
        vec![("a_plugin_with_nothing_to_choose_has_no_programs", none)];
    if format == Format::Vst3 {
        list.extend([
            ("the_plugin_lists_its_programs", listed as Case),
            ("setting_the_parameter_chooses_the_program", chosen),
            ("new_programs_are_noticed", changed),
            ("a_list_too_long_is_an_error", too_long),
        ]);
    }
    list
}

/// The test plugin's lists have no parameter that chooses from them, so none is given.
fn none(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    assert_eq!(plugin.programs().expect("not an error"), []);
    let layout = layout(context, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    assert_eq!(controller.programs().expect("not an error"), []);
    close(deactivate(controller, processor));
}

/// The names of each list, with the parameter and each program's value.
fn read(lists: &[tutti_plugin_types::ProgramList]) -> Vec<spec::Listed<'_>> {
    lists
        .iter()
        .map(|list| {
            let programs = list
                .programs
                .iter()
                .map(|p| (p.name.as_str(), p.value.get()))
                .collect();
            (list.name.as_str(), list.param.get(), programs)
        })
        .collect()
}

fn listed(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::PROGRAM_PARAM);
    let expected = [spec::program_list()];
    assert_eq!(read(&plugin.programs().expect("programs")), expected);
    let layout = layout(context, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    assert_eq!(read(&controller.programs().expect("programs")), expected);
    close(deactivate(controller, processor));
}

/// The pitch name of the unit's selected program says which program the plugin has.
fn chosen(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::PROGRAM_PARAM);
    let layout = layout(context, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    let lists = controller.programs().expect("programs");
    let list = &lists[0];
    for (program, named) in [(1, spec::PROGRAMS[1]), (0, spec::PROGRAMS[0])] {
        controller
            .set(list.param, list.programs[program].value)
            .expect("a value");
        let names = controller.note_names().expect("names");
        let selected = names.iter().find(|n| n.channel == Some(10)).expect("a tom");
        assert_eq!(selected.name, named.0);
    }
    assert_eq!(list.param, ParamId::new(id::MODE));
    close(deactivate(controller, processor));
}

/// A program list's change says so; the units moving to other channels does not.
fn changed(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    plugin.take_notices();
    trigger_plugin(&mut plugin, 0, trigger::BUS_UNITS);
    assert!(!plugin.take_notices().contains(&Notice::ProgramsChanged));
    let layout = layout(context, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    controller.take_notices();
    trigger_controller(&mut controller, 0, trigger::PITCH_NAMES, None);
    let notices = controller.take_notices();
    assert!(notices.contains(&Notice::ProgramsChanged), "{notices:?}");
    assert!(notices.contains(&Notice::NoteNamesChanged), "{notices:?}");
    close(deactivate(controller, processor));
}

fn too_long(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::HUGE_PROGRAM_LIST);
    let error = plugin.programs().expect_err("2^20 + 1 programs");
    assert_eq!(error.kind(), ErrorKind::Malformed, "{error}");
    close(plugin);
}
