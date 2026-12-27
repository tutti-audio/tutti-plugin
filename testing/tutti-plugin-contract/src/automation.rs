//! What the plugin is to show of a parameter (`param-indication.h`, `ivstautomationstate.h`): its automation, and the
//! hardware knob that changes it.

use tutti_plugin_types::rgb::RGBA8;
use tutti_plugin_types::{AutomationState, ControlMapping, ErrorKind, ParamId};
use tutti_shared_plugin::transcript::{Kind, Record};

use crate::Format;
use crate::cases::{
    Case, CaseContext, controller_transcripts, load, load_single_component, trigger_plugin,
};
use crate::hosting::{Controller, Plugin, Processor};
use crate::process::{end, layout, setup};
use crate::spec::{id, trigger};

const GAIN: ParamId = ParamId::new(id::GAIN);
const TONE: ParamId = ParamId::new(id::TONE);

pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![(
        "what_a_plugin_does_not_show_is_unsupported",
        unsupported as Case,
    )];
    match format {
        Format::Clap => {
            list.push(("the_plugin_is_told_of_each_automation", each));
            list.push(("the_plugin_is_told_of_its_knobs", mapping));
        }
        Format::Vst3 => {
            list.push(("the_plugin_is_told_of_its_automation_as_a_whole", whole));
            list.push(("a_refused_automation_state_is_told_again", refused));
        }
        Format::Au => {}
    }
    if format != Format::Au {
        list.push(("no_parameter_shows_nothing", unknown));
    }
    list
}

fn activate(context: &CaseContext<'_>, plugin: Plugin) -> (Controller, Processor<f32>) {
    plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"))
}

/// What the plugin was told, in order. The last object of its transcripts is the one told.
fn told(controller: &mut Controller) -> Vec<(Kind, u32, f64)> {
    let saved = controller_transcripts(controller);
    let is_told = |r: &&Record| {
        matches!(
            r.kind,
            Kind::Automation | Kind::Mapping | Kind::IndicationText | Kind::IndicationColor
        )
    };
    saved
        .last()
        .expect("a transcript")
        .records
        .iter()
        .filter(is_told)
        .map(|r| (r.kind, r.id, r.value))
        .collect()
}

/// `CLAP_PARAM_INDICATION_AUTOMATION_*`.
fn each(context: &CaseContext<'_>) {
    let (mut controller, processor) = activate(context, load(context));
    let orange = Some(RGBA8::new(0x11, 0x22, 0x33, 0x44));
    for (state, color) in [
        (AutomationState::Present, None),
        (AutomationState::Playing, orange),
        (AutomationState::Recording, None),
        (AutomationState::Overriding, None),
        (AutomationState::None, None),
    ] {
        controller
            .show_automation(GAIN, state, color)
            .expect("the plugin shows it");
    }
    let no_color = (Kind::IndicationColor, 0, 0.0);
    let state = |value| (Kind::Automation, id::GAIN, value);
    assert_eq!(
        told(&mut controller),
        [
            state(1.0),
            no_color,
            state(2.0),
            (Kind::IndicationColor, 0x4411_2233, 1.0),
            state(3.0),
            no_color,
            state(4.0),
            no_color,
            state(0.0),
            no_color,
        ]
    );
    end(controller, processor);
}

fn mapping(context: &CaseContext<'_>) {
    let (mut controller, processor) = activate(context, load(context));
    let knob = ControlMapping {
        label: Some("Knob".into()),
        description: None,
        color: Some(RGBA8::new(0x11, 0x22, 0x33, 0x44)),
    };
    controller
        .show_mapping(TONE, Some(&knob))
        .expect("the plugin shows it");
    controller
        .show_mapping(TONE, None)
        .expect("the plugin shows it");
    let bad = ControlMapping {
        description: Some("a\0b".into()),
        ..ControlMapping::default()
    };
    let error = controller
        .show_mapping(TONE, Some(&bad))
        .expect_err("a NUL ends the text");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    let no_text = (Kind::IndicationText, 0, -1.0);
    assert_eq!(
        told(&mut controller),
        [
            (Kind::Mapping, id::TONE, 1.0),
            (Kind::IndicationText, u32::from_le_bytes(*b"Knob"), 4.0),
            no_text,
            (Kind::IndicationColor, 0x4411_2233, 1.0),
            (Kind::Mapping, id::TONE, 0.0),
            no_text,
            no_text,
            (Kind::IndicationColor, 0, 0.0),
        ]
    );
    end(controller, processor);
}

/// `kReadState` is 1 and `kWriteState` 2. The plugin hears of a change alone, and first of all where it starts.
fn whole(context: &CaseContext<'_>) {
    use AutomationState::{None, Overriding, Playing, Present, Recording};
    let (mut controller, processor) = activate(context, load(context));
    for (id, state) in [
        (GAIN, Present),
        (GAIN, Playing),
        (TONE, Playing),
        (GAIN, Recording),
        (TONE, Overriding),
        (TONE, None),
        (GAIN, None),
    ] {
        controller
            .show_automation(id, state, Option::None)
            .expect("the plugin shows it");
    }
    let whole = |state| (Kind::Automation, u32::MAX, state);
    assert_eq!(
        told(&mut controller),
        [whole(0.0), whole(1.0), whole(3.0), whole(2.0), whole(0.0)]
    );
    end(controller, processor);
}

fn refused(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::REFUSE_AUTOMATION);
    let (mut controller, processor) = activate(context, plugin);
    for _ in 0..2 {
        let error = controller
            .show_automation(GAIN, AutomationState::Playing, None)
            .expect_err("the plugin refuses");
        assert_eq!(error.kind(), ErrorKind::Refused);
    }
    let read = (Kind::Automation, u32::MAX, 1.0);
    assert_eq!(told(&mut controller), [read, read]);
    end(controller, processor);
}

fn unknown(context: &CaseContext<'_>) {
    let (mut controller, processor) = activate(context, load(context));
    let id = ParamId::new(4000);
    let automation = controller.show_automation(id, AutomationState::Playing, None);
    let mapping = controller.show_mapping(id, None);
    for result in [automation, mapping] {
        assert_eq!(
            result.expect_err("no such parameter").kind(),
            ErrorKind::NotFound
        );
    }
    assert_eq!(told(&mut controller), []);
    end(controller, processor);
}

/// CLAP's plugin without `clap.param-indication`; for VST 3, the single-component instrument, which has no
/// `IAutomationState`; an Audio Unit, whose interface has neither.
fn unsupported(context: &CaseContext<'_>) {
    let mut plugin = match context.format {
        Format::Vst3 => load_single_component(context),
        Format::Clap | Format::Au => load(context),
    };
    if context.format == Format::Clap {
        trigger_plugin(&mut plugin, 0, trigger::NO_INDICATION);
    }
    let id = plugin
        .params()
        .expect("parameters")
        .into_iter()
        .find_map(Result::ok)
        .expect("a parameter")
        .id();
    let ports = plugin.ports().expect("ports");
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(tutti_plugin_types::Layout::default_for(&ports)))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    let automation = controller.show_automation(id, AutomationState::Playing, None);
    let mapping = controller.show_mapping(id, None);
    for result in [automation, mapping] {
        assert_eq!(
            result.expect_err("not shown").kind(),
            ErrorKind::Unsupported
        );
    }
    end(controller, processor);
}
