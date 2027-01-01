//! `Controller::set_bypass`: a CLAP or VST 3 plugin's parameter flagged for it (`CLAP_PARAM_IS_BYPASS`, `kIsBypass`),
//! and an Audio Unit's `shouldBypassEffect`.

use tutti_events::Timed;
use tutti_plugin_types::{ErrorKind, ParamChange, ParamId};
use tutti_units::{Normalized, Samples};

use crate::Format;
use crate::cases::{Case, CaseContext, load, trigger_plugin};
use crate::events::run;
use crate::hosting::{Controller, Hosting, Plugin, Processor};
use crate::process::{end, layout, setup};
use crate::spec::{id, trigger};

pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        Format::Clap | Format::Vst3 => vec![
            ("bypass_is_the_flagged_parameter", a_parameter),
            ("a_plugin_with_no_bypass_says_so", none),
        ],
        Format::Au => vec![
            ("bypass_is_the_units_property", a_property),
            ("a_unit_that_keeps_no_bypass_says_so", no_property),
        ],
    }
}

fn activate(context: &CaseContext<'_>, plugin: Plugin) -> (Controller, Processor<f32>) {
    plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"))
}

/// `Mode`, which the test plugin flags as its bypass here: it has the end of its range once a block has run, and is
/// pending until then.
fn a_parameter(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::EXTRA_FLAGS);
    let (mut controller, mut processor) = activate(context, plugin);
    let mode = ParamId::new(id::MODE);
    for (bypass, end) in [(true, 1.0), (false, 0.0)] {
        controller.set_bypass(bypass).expect("a bypass");
        let pending: Vec<_> = controller.pending();
        assert_eq!(pending.len(), 1);
        assert_eq!((pending[0].0, pending[0].1.get()), (mode, end));
        assert_eq!(controller.is_bypassed().expect("an answer"), bypass);
        controller.wait_for_the_controller();
        run(&mut processor);
        assert_eq!(controller.pending(), []);
        assert_eq!(controller.is_bypassed().expect("an answer"), bypass);
        assert_eq!(controller.value(mode).expect("a value").get(), end);
    }
    // Automated: the value of a block is the one read after it. In process a VST 3 plugin's controller learns of it
    // with a take; a server tells it before it answers.
    let value = Normalized::MAX;
    processor
        .push_param(Timed::new(Samples::ZERO, ParamChange { id: mode, value }))
        .expect("room");
    run(&mut processor);
    if matches!(context.hosting, Hosting::InProcess) {
        controller.take_notices();
    }
    assert!(controller.is_bypassed().expect("an answer"));
    end(controller, processor);
}

fn none(context: &CaseContext<'_>) {
    let (mut controller, processor) = activate(context, load(context));
    let set = controller.set_bypass(true).expect_err("no bypass");
    let read = controller.is_bypassed().expect_err("no bypass");
    assert_eq!(set.kind(), ErrorKind::Unsupported, "{set}");
    assert_eq!(read.kind(), ErrorKind::Unsupported, "{read}");
    end(controller, processor);
}

/// Apple's setter answers nothing, so the host reads the value back. A unit that keeps none is never bypassed: to turn
/// bypass on is `Unsupported`, and to turn it off succeeds.
fn no_property(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::NO_BYPASS);
    let (mut controller, processor) = activate(context, plugin);
    let error = controller.set_bypass(true).expect_err("no bypass");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert!(!controller.is_bypassed().expect("an answer"));
    controller.set_bypass(false).expect("it is not bypassed");
    end(controller, processor);
}

/// The unit has it at the call, without a block.
fn a_property(context: &CaseContext<'_>) {
    let (mut controller, processor) = activate(context, load(context));
    assert!(!controller.is_bypassed().expect("an answer"));
    for bypass in [true, false] {
        controller.set_bypass(bypass).expect("a bypass");
        assert_eq!(controller.is_bypassed().expect("an answer"), bypass);
    }
    end(controller, processor);
}
