//! The cases of what VST 3's edit controller is told of the values its processor was given or wrote: the
//! `setParamNormalized` calls the test plugin's controller records, and what `Controller::value` then answers. A CLAP
//! plugin is one object, so its host has nothing to tell it.

use std::num::NonZeroU32;

use crate::hosting::{Controller, Processor};
use tutti_midi1::U7;
use tutti_midi1::channel_voice::Message;
use tutti_midi1::control_change::ControllerNumber;
use tutti_plugin_types::{Event, Notice, ParamId};
use tutti_shared_plugin::transcript::Kind;

use crate::cases::{Case, CaseContext, controller_transcripts, trigger_controller};
use crate::events::{n, param_changes, push, push_value, run, start, start_with};
use crate::process::{Audio, block, end, main_signal};
use crate::spec::{id, script, trigger};

pub(crate) fn cases() -> Vec<(&'static str, Case)> {
    vec![
        ("a_pushed_change_reaches_the_controller", pushed),
        ("a_mapped_controller_reaches_the_controller", mapped),
        ("a_value_the_plugin_wrote_reaches_the_controller", written),
        ("an_older_value_does_not_replace_a_pending_one", waiting_set),
        (
            "a_pushed_change_replaces_a_value_waiting_for_room",
            waiting_for_room,
        ),
        ("an_edit_after_a_block_is_not_overwritten", edit_after),
        (
            "an_earlier_block_does_not_undo_a_values_change",
            values_change,
        ),
        ("a_change_starts_from_the_controllers_value", point_before),
        ("an_echo_of_a_told_value_is_no_edit", echo),
        ("a_failed_block_tells_the_controller_nothing", failed_block),
        ("only_a_manual_parameter_is_bracketed", bracketed),
        (
            "a_value_told_to_the_controller_follows_the_earlier_blocks",
            told_after_blocks,
        ),
        (
            "a_values_change_does_not_send_the_value_told",
            told_then_values_change,
        ),
    ]
}

/// The parameter and value of each `setParamNormalized` the controller was given.
fn told(controller: &mut Controller) -> Vec<(u32, f64)> {
    controller_transcripts(controller)[1]
        .of(Kind::ControllerSet)
        .map(|r| (r.id, r.value))
        .collect()
}

fn assert_value(controller: &mut Controller, param: u32, expected: f64) {
    let value = controller
        .value(ParamId::new(param))
        .expect("a value")
        .get();
    assert!(
        (value - expected).abs() < 1e-12,
        "parameter {param} is {value}, not {expected}"
    );
}

fn set(controller: &mut Controller, param: u32, value: f64) {
    controller
        .set(ParamId::new(param), n(value))
        .expect("a value");
}

fn take(controller: &mut Controller) {
    assert_eq!(controller.take_notices(), []);
}

/// Three changes of `Gain` in a block are one call, with the last, at the take and not before it. Nothing is told
/// twice.
fn pushed(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    for (at, value) in [(5, 0.25), (10, 0.375), (20, 0.625)] {
        push_value(&mut processor, at, id::GAIN, value);
    }
    run(&mut processor);
    assert_value(&mut controller, id::GAIN, 0.5);
    assert_eq!(told(&mut controller), [], "not before the take");
    take(&mut controller);
    assert_eq!(told(&mut controller), [(id::GAIN, 0.625)]);
    assert_value(&mut controller, id::GAIN, 0.625);
    take(&mut controller);
    run(&mut processor);
    take(&mut controller);
    assert_eq!(told(&mut controller), [(id::GAIN, 0.625)], "told once");
    end(controller, processor);
}

/// CC 74 is `Gain`'s, and controller 1 the hidden parameter's.
fn mapped(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    for (controller_number, value) in [(74, 64), (1, 127)] {
        let message = Message::ControlChange {
            controller: ControllerNumber::new(controller_number).expect("a controller"),
            value: U7::new(value).expect("a data byte"),
        };
        let event = Event::Midi {
            port: 0,
            channel: 0,
            message,
        };
        push(&mut processor, 8, event);
    }
    run(&mut processor);
    assert_value(&mut controller, id::GAIN, 0.5);
    take(&mut controller);
    let gain = 64.0 / 127.0;
    assert_eq!(told(&mut controller), [(id::GAIN, gain), (id::HIDDEN, 1.0)]);
    assert_value(&mut controller, id::GAIN, gain);
    assert_value(&mut controller, id::HIDDEN, 1.0);
    end(controller, processor);
}

/// The test plugin writes `Gain` at 0.25 and then 0.75, `Tone` at 0.5 and a parameter it does not have. What it wrote
/// of `Gain` wins over what the block was given.
fn written(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, script::EMIT);
    push_value(&mut processor, 5, id::GAIN, 0.125);
    run(&mut processor);
    assert_value(&mut controller, id::GAIN, 0.5);
    assert_eq!(told(&mut controller), []);
    take(&mut controller);
    assert_eq!(told(&mut controller), [(id::GAIN, 0.75), (id::TONE, 0.5)]);
    assert_value(&mut controller, id::GAIN, 0.75);
    assert_value(&mut controller, id::TONE, 0.5);
    end(controller, processor);
}

/// The block's value is older than the `set` after it, whether or not the set value has had its block at the take.
fn waiting_set(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = id::GAIN;
    push_value(&mut processor, 5, gain, 0.25);
    run(&mut processor);
    set(&mut controller, gain, 0.875);
    take(&mut controller);
    assert_eq!(told(&mut controller), [(gain, 0.875)], "the set's own call");
    run(&mut processor);
    take(&mut controller);
    assert_eq!(told(&mut controller), [(gain, 0.875), (gain, 0.875)]);

    push_value(&mut processor, 5, gain, 0.25);
    run(&mut processor);
    set(&mut controller, gain, 0.625);
    run(&mut processor);
    take(&mut controller);
    assert_eq!(told(&mut controller)[2..], [(gain, 0.625), (gain, 0.625)]);
    end(controller, processor);
}

/// With room for one parameter change a block, the pushed change takes it, and the value set before is the older of
/// the two: the controller is told the pushed one, and no later block gives the set one.
fn waiting_for_room(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.param_changes = NonZeroU32::new(1).expect("one");
    });
    let gain = id::GAIN;
    set(&mut controller, gain, 0.875);
    // A server has the set and a block on two ways: asked for what the set told its controller, it
    // has the set before the block that is sent next.
    assert_eq!(told(&mut controller), [(gain, 0.875)], "the set's own call");
    push_value(&mut processor, 5, gain, 0.25);
    run(&mut processor);
    assert_eq!(controller.pending(), []);
    take(&mut controller);
    assert_eq!(told(&mut controller), [(gain, 0.875), (gain, 0.25)]);
    run(&mut processor);
    take(&mut controller);
    assert_eq!(told(&mut controller), [(gain, 0.875), (gain, 0.25)]);
    end(controller, processor);
}

/// The plugin's window moves `Gain` after the block: the block's value is not told, and the edited one is once the
/// processor has had it.
fn edit_after(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = id::GAIN;
    push_value(&mut processor, 5, gain, 0.25);
    run(&mut processor);
    trigger_controller(&mut controller, 0, trigger::EDIT_LONE, None);
    assert_eq!(controller.take_notices().len(), 1, "the edit");
    assert_eq!(told(&mut controller), []);
    run(&mut processor);
    take(&mut controller);
    assert_eq!(told(&mut controller), [(gain, 0.125)]);
    assert_value(&mut controller, gain, 0.125);
    end(controller, processor);
}

/// The controller changes `Gain` itself, as a program change does, after a block and before the take.
fn change_values(controller: &mut Controller, gain: f64) {
    trigger_controller(controller, 0, trigger::VALUES, Some(gain));
    assert_eq!(
        controller.take_notices(),
        [Notice::ParamsChanged {
            values: true,
            info: false
        }]
    );
}

fn values_change(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    push_value(&mut processor, 5, id::GAIN, 0.25);
    run(&mut processor);
    change_values(&mut controller, 0.875);
    assert_eq!(told(&mut controller), []);
    assert_value(&mut controller, id::GAIN, 0.875);
    end(controller, processor);
}

/// The processor is told the controller's values and gives the plugin none of them: the block has the two changes of
/// its change alone, and its value reaches the controller as any other.
fn point_before(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    change_values(&mut controller, 0.875);
    assert_eq!(controller.pending().len(), 0);
    push_value(&mut processor, 5, id::GAIN, 0.25);
    run(&mut processor);
    assert_eq!(
        param_changes(&mut controller),
        [(id::GAIN, 0.875, 4), (id::GAIN, 0.25, 5)]
    );
    take(&mut controller);
    assert_eq!(told(&mut controller), [(id::GAIN, 0.25)]);
    end(controller, processor);
}

fn echo(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::EDIT_ECHO, None);
    push_value(&mut processor, 5, id::GAIN, 0.25);
    run(&mut processor);
    take(&mut controller);
    assert_eq!(told(&mut controller), [(id::GAIN, 0.25)]);
    take(&mut controller);
    assert_eq!(controller.pending().len(), 0);
    end(controller, processor);
}

fn failed_block(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, script::REFUSE_PROCESS);
    push_value(&mut processor, 5, id::GAIN, 0.25);
    let inputs = [main_signal(2, 64)];
    let mut outputs = [Audio::unwritten(2, 64)];
    block(&mut processor, 64, None, &inputs, &mut outputs).expect_err("a failing block");
    take(&mut controller);
    assert_eq!(told(&mut controller), []);
    end(controller, processor);
}

/// What a block gave the plugin is told to the controller before a value told after it, not over it at the next take.
fn told_after_blocks(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = id::GAIN;
    push_value(&mut processor, 5, gain, 0.25);
    run(&mut processor);
    controller
        .set_controller_value(ParamId::new(gain), n(0.875))
        .expect("a value");
    take(&mut controller);
    assert_eq!(told(&mut controller), [(gain, 0.25), (gain, 0.875)]);
    assert_value(&mut controller, gain, 0.875);
    end(controller, processor);
}

/// The controller raises a values change while it still has the value told: the value the processor was already owed
/// stays the one it is given, and it learns nothing of the told one, so the point before its next change is what the
/// plugin has.
fn told_then_values_change(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = id::GAIN;
    set(&mut controller, gain, 0.25);
    controller
        .set_controller_value(ParamId::new(gain), n(0.875))
        .expect("a value");
    change_values(&mut controller, 0.875);
    assert_eq!(
        controller
            .pending()
            .into_iter()
            .map(|(id, v)| (id.get(), v.get()))
            .collect::<Vec<_>>(),
        [(gain, 0.25)]
    );
    run(&mut processor);
    assert_eq!(param_changes(&mut controller), [(gain, 0.25, 0)]);

    controller
        .set_controller_value(ParamId::new(gain), n(0.875))
        .expect("a value");
    change_values(&mut controller, 0.875);
    assert_eq!(controller.pending().len(), 0);
    push_value(&mut processor, 5, gain, 0.625);
    run(&mut processor);
    assert_eq!(
        param_changes(&mut controller)[1..],
        [(gain, 0.25, 4), (gain, 0.625, 5)]
    );
    end(controller, processor);
}

/// The kinds of the calls that told the controller of `Gain`, after one block.
fn calls(controller: &mut Controller, processor: &mut Processor<f32>) -> Vec<Kind> {
    run(processor);
    take(controller);
    controller_transcripts(controller)[1]
        .records
        .iter()
        .filter(|r| r.id == id::GAIN)
        .map(|r| r.kind)
        .filter(|k| matches!(k, Kind::BeginEdit | Kind::ControllerSet | Kind::EndEdit))
        .collect()
}

/// The header brackets the host's edits of a parameter that is not automatable; what the plugin wrote is no edit of the
/// host's.
fn bracketed(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, script::MANUAL_GAIN);
    push_value(&mut processor, 5, id::GAIN, 0.25);
    assert_eq!(
        calls(&mut controller, &mut processor),
        [Kind::BeginEdit, Kind::ControllerSet, Kind::EndEdit]
    );
    end(controller, processor);
    let (mut controller, mut processor) = start(context, script::MANUAL_GAIN | script::EMIT);
    assert_eq!(
        calls(&mut controller, &mut processor),
        [Kind::ControllerSet]
    );
    end(controller, processor);
}
