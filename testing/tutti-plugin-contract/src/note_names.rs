//! A plugin's names for notes (`note-name.h`, `ivstunits.h`): what `note_names` gives, and the notice that they
//! changed.

use tutti_plugin_types::{NoteName, Notice, ParamId};
use tutti_units::Normalized;

use crate::cases::{
    Case, CaseContext, close, deactivate, load, load_single_component, trigger_controller,
    trigger_plugin,
};
use crate::process::{layout, setup};
use crate::spec::{id, trigger};
use crate::{Format, spec};

pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    // Apple's interface has no note names.
    if format == Format::Au {
        return Vec::new();
    }
    let mut list: Vec<(&'static str, Case)> = vec![
        ("the_plugin_names_its_notes", named),
        ("new_note_names_are_noticed", renamed),
        ("a_plugin_that_names_no_note_has_no_names", none),
    ];
    if format == Format::Vst3 {
        list.push(("a_unit_that_moves_takes_its_names_along", moved));
        list.push(("the_selected_program_names_its_notes", selected));
        list.push((
            "a_program_value_outside_the_range_selects_no_program",
            no_program_selected,
        ));
    }
    list
}

fn read(names: &[NoteName]) -> Vec<spec::Named<'_>> {
    names
        .iter()
        .map(|n| {
            (
                n.name.as_str(),
                n.port,
                n.channel,
                n.key.map(|key| key.get()),
            )
        })
        .collect()
}

fn named(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let expected = spec::note_names(context.format);
    assert_eq!(read(&plugin.note_names().expect("names")), expected);
    let layout = layout(context, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    assert_eq!(read(&controller.note_names().expect("names")), expected);
    let mut plugin = deactivate(controller, processor);
    assert_eq!(read(&plugin.note_names().expect("names")), expected);
    close(plugin);
}

fn renamed(context: &CaseContext<'_>) {
    let plugin = load(context);
    let layout = layout(context, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    controller.take_notices();
    trigger_controller(&mut controller, 0, trigger::PITCH_NAMES, None);
    assert!(
        controller
            .take_notices()
            .contains(&Notice::NoteNamesChanged)
    );
    let names = controller.note_names().expect("names");
    assert_eq!(read(&names)[0].0, "Kick 2");
    close(deactivate(controller, processor));
}

/// A program chosen with no block run since is read: the controller is told at once.
fn selected(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::PROGRAM_PARAM);
    let layout = layout(context, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    // `Mode` has four steps, so program 1 is a third of the way.
    for (value, named) in [(0.0, spec::PROGRAMS[0]), (1.0 / 3.0, spec::PROGRAMS[1])] {
        let value = Normalized::new(value).expect("in range");
        controller
            .set(ParamId::new(id::MODE), value)
            .expect("a value");
        let [kick, snare, middle] = spec::note_names(context.format);
        let expected = [kick, snare, named, middle];
        assert_eq!(read(&controller.note_names().expect("names")), expected);
    }
    let mut plugin = deactivate(controller, processor);
    assert_eq!(
        read(&plugin.note_names().expect("names"))[2],
        spec::PROGRAMS[1]
    );
    close(plugin);
}

/// The unit of several programs, its program unreadable, names nothing; the other units keep their names.
fn no_program_selected(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::PROGRAM_UNREADABLE);
    let [kick, snare, middle] = spec::note_names(context.format);
    let names = plugin.note_names().expect("names");
    assert_eq!(read(&names), [kick, snare, middle]);
    close(plugin);
}

fn moved(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    plugin.take_notices();
    trigger_plugin(&mut plugin, 0, trigger::BUS_UNITS);
    assert!(plugin.take_notices().contains(&Notice::NoteNamesChanged));
    let names = plugin.note_names().expect("names");
    assert_eq!(read(&names)[0], ("Kick", Some(0), Some(11), Some(36)));
    close(plugin);
}

/// CLAP's plugin without `clap.note-name`; for VST 3, the single-component instrument, which has no `IUnitInfo`.
fn none(context: &CaseContext<'_>) {
    let mut plugin = match context.format {
        Format::Clap => {
            let mut plugin = load(context);
            trigger_plugin(&mut plugin, 0, trigger::NO_PITCH_NAMES);
            plugin
        }
        Format::Vst3 => load_single_component(context),
        Format::Au => unreachable!("an Audio Unit has no note names"),
    };
    assert_eq!(plugin.note_names().expect("not an error"), []);
    close(plugin);
}
