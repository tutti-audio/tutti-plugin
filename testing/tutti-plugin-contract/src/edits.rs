//! The cases of the edits a plugin's user makes in the plugin's own window: `Controller::take_notices` and
//! `Processor::in_gesture`, over what the test plugin's edit triggers do.
//!
//! VST 3 edits through the component handler on the main thread; CLAP writes gesture and value events in the block that
//! brought the trigger.

use crate::hosting::{Controller, Hosting, Processor};
use tutti_plugin_host::Output;
use tutti_plugin_types::{Capacity, EditKind, Notice, ParamChange, ParamId, StatePurpose};
use tutti_units::Losses;

use crate::cases::{Case, CaseContext, last_given, load, trigger_controller, trigger_plugin};
use crate::events::{n, param_changes, push_value, reset, start};
use crate::process::{Audio, end, layout, main_signal, on_audio_thread, run_block, setup};
use crate::spec::{id, trigger};
use crate::{Format, spec};

const FRAMES: usize = 64;

/// The cases of the edits.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        ("a_gesture_is_begin_value_end", a_gesture),
        ("an_open_gesture_ends_at_a_later_take", open_then_end),
        ("a_gesture_that_ended_before_another_began", ended_and_open),
        ("a_value_with_no_gesture", a_lone_value),
        ("two_gestures_between_takes", two_gestures),
        ("two_parameters_edited_at_once", interleaved),
        ("values_inside_and_outside_a_gesture", mixed),
        ("in_gesture_is_true_between_begin_and_end", in_gesture),
        (
            "a_change_pushed_during_a_gesture_arrives",
            pushed_during_a_gesture,
        ),
        ("a_reset_leaves_a_gesture_open", reset_keeps_a_gesture),
        ("edit_notices_come_after_the_levels", after_the_levels),
        ("an_edit_of_an_undeclared_parameter", undeclared),
        ("blocks_with_gestures_allocate_nothing", nothing_allocates),
        ("a_block_says_what_it_left_for_the_take", left_for_the_take),
        ("an_inactive_plugin_is_flushed_for_its_edits", flushed),
    ];
    if format == Format::Au {
        list.push((
            "an_edit_not_read_before_a_restore_is_still_told",
            edit_not_read_before_a_restore as Case,
        ));
        // The unit's edits are its parameters' already: a block has nothing to leave for the take, and its tree
        // declares every address an edit can have.
        list.retain(|(name, _)| {
            !matches!(
                *name,
                "a_block_says_what_it_left_for_the_take" | "an_edit_of_an_undeclared_parameter"
            )
        });
    }
    list.extend(format_cases(format));
    list
}

fn format_cases(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        Format::Clap => vec![
            ("the_edits_of_a_failed_block_are_told", a_failed_block),
            ("a_refused_block_edits_nothing", a_refused_block),
            ("a_gesture_event_out_of_turn_is_counted", out_of_turn),
        ],
        Format::Vst3 => vec![
            (
                "an_edited_value_reaches_the_processor",
                reaches_the_processor,
            ),
            ("an_edit_made_while_it_plays_is_delivered", while_it_plays),
            (
                "an_edit_of_a_read_only_parameter_is_delivered",
                hidden_and_read_only,
            ),
            (
                "a_value_set_after_an_edit_is_the_one_kept",
                set_after_an_edit,
            ),
            ("the_echo_of_a_set_value_is_no_edit", the_echo),
            ("edits_before_activation_are_not_lost", before_activation),
            ("edits_during_activation_are_not_lost", during_activation),
            ("an_inactive_plugins_edits_are_taken", inactive),
            ("deactivation_returns_the_edits_not_taken", not_taken),
            ("a_group_of_gestures", a_group),
            ("a_group_of_values", a_group_of_values),
            ("a_request_for_the_editor_is_told_once", the_editor),
        ],
        // Apple's interface has no groups of edits and no call that asks for the editor.
        Format::Au => vec![
            (
                "an_edited_value_reaches_the_processor",
                reaches_the_processor,
            ),
            ("an_edit_made_while_it_plays_is_delivered", while_it_plays),
            (
                "an_edit_of_a_read_only_parameter_is_delivered",
                hidden_and_read_only,
            ),
            (
                "a_value_set_after_an_edit_is_the_one_kept",
                set_after_an_edit,
            ),
            (
                "an_edit_replaces_a_value_that_waits_for_a_block",
                edit_after_a_value,
            ),
            ("the_echo_of_a_set_value_is_no_edit", the_echo),
            ("edits_before_activation_are_not_lost", before_activation),
            ("edits_during_activation_are_not_lost", during_activation),
            ("an_inactive_plugins_edits_are_taken", inactive),
            ("deactivation_returns_the_edits_not_taken", not_taken),
        ],
    }
}

/// An empty block leaves nothing. A CLAP plugin's edit in a block is read by the take; so is a value a VST 3 block was
/// given, whether pushed or set, which the controller is to be told.
fn left_for_the_take(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    run(&mut processor);
    let _ = controller.take_notices();
    let _ = processor.take_for_controller();
    run(&mut processor);
    assert!(!processor.take_for_controller(), "an empty block");
    if clap(context.format) {
        edit(
            context,
            &mut controller,
            &mut processor,
            trigger::EDIT_GESTURE,
        );
    } else {
        push_value(&mut processor, 0, id::GAIN, 0.25);
        run(&mut processor);
    }
    assert!(processor.take_for_controller());
    assert!(!processor.take_for_controller(), "told once");
    if !clap(context.format) {
        controller
            .set(ParamId::new(id::GAIN), n(0.75))
            .expect("a value");
        let mut out = Output::new(&Capacity::default());
        on_audio_thread(|| processor.flush(&mut out)).expect("a flush");
        assert!(processor.take_for_controller(), "a value of a flush");
    }
    end(controller, processor);
}

fn begin(param: u32) -> Notice {
    edit_of(param, EditKind::Begin)
}

pub(crate) fn value(param: u32, at: f64) -> Notice {
    edit_of(param, EditKind::Value(n(at)))
}

pub(crate) fn done(param: u32) -> Notice {
    edit_of(param, EditKind::End)
}

fn edit_of(param: u32, kind: EditKind) -> Notice {
    Notice::Edit {
        id: ParamId::new(param),
        kind,
    }
}

pub(crate) fn clap(format: Format) -> bool {
    match format {
        Format::Clap => true,
        Format::Vst3 | Format::Au => false,
    }
}

/// Whether an edited value is one the host still has to give the processor: a VST 3 controller's is, and an Audio
/// Unit's parameter has it already.
fn owed(format: Format, values: Vec<(u32, f64)>) -> Vec<(u32, f64)> {
    match format {
        Format::Clap | Format::Vst3 => values,
        Format::Au => Vec::new(),
    }
}

/// One block, inside `assert_no_alloc`; what the plugin wrote.
pub(crate) fn run(processor: &mut Processor<f32>) -> Output {
    let mut out = Output::new(&Capacity::default());
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    on_audio_thread(|| run_block(processor, &mut out, &inputs, &mut outputs)).expect("a block");
    out
}

/// Makes the test plugin edit what `told` names: VST 3 at once, CLAP in a block, whose output this answers.
pub(crate) fn edit(
    context: &CaseContext<'_>,
    controller: &mut Controller,
    processor: &mut Processor<f32>,
    told: u8,
) -> Option<Output> {
    if clap(context.format) {
        script(controller, told);
        Some(run(processor))
    } else {
        trigger_controller(controller, 0, told, None);
        None
    }
}

/// Sets the test plugin's `Script` to `told`, which the next block gives it.
fn script(controller: &mut Controller, told: u8) {
    let value = n(f64::from(told) / 255.0);
    controller
        .set(ParamId::new(id::SCRIPT), value)
        .expect("a value");
}

/// The values the processor gave the plugin, all at offset 0.
fn changes(controller: &mut Controller) -> Vec<(u32, f64)> {
    let changes = param_changes(controller);
    assert!(changes.iter().all(|change| change.2 == 0), "{changes:?}");
    changes.iter().map(|change| (change.0, change.1)).collect()
}

/// The plugin's value of parameter `param` is `at`, to what an f32 keeps of it.
fn near(controller: &mut Controller, param: u32, at: f64) {
    let value = controller.value(ParamId::new(param)).expect("a value");
    assert!((value.get() - at).abs() < 1e-6, "{value:?} is not {at}");
}

fn pending(controller: &Controller) -> Vec<(u32, f64)> {
    controller
        .pending()
        .into_iter()
        .map(|(param, value)| (param.get(), value.get()))
        .collect()
}

fn a_gesture(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let out = edit(
        context,
        &mut controller,
        &mut processor,
        trigger::EDIT_GESTURE,
    );
    let gain = id::GAIN;
    assert_eq!(
        controller.take_notices(),
        [begin(gain), value(gain, 0.5), done(gain)]
    );
    assert_eq!(controller.take_notices(), []);
    if let Some(out) = out {
        assert_eq!(out.params(), [], "a gestured value is an edit alone");
        assert_eq!(out.losses(), Losses::ZERO);
    }
    end(controller, processor);
}

fn open_then_end(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = id::GAIN;
    edit(context, &mut controller, &mut processor, trigger::EDIT_OPEN);
    assert_eq!(controller.take_notices(), [begin(gain), value(gain, 0.75)]);
    edit(context, &mut controller, &mut processor, trigger::EDIT_END);
    assert_eq!(controller.take_notices(), [done(gain)]);
    end(controller, processor);
}

fn ended_and_open(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = id::GAIN;
    edit(context, &mut controller, &mut processor, trigger::EDIT_OPEN);
    assert_eq!(controller.take_notices().len(), 2);
    edit(
        context,
        &mut controller,
        &mut processor,
        trigger::EDIT_AGAIN,
    );
    assert_eq!(
        controller.take_notices(),
        [done(gain), begin(gain), value(gain, 0.125)]
    );
    end(controller, processor);
}

/// A CLAP value outside a gesture stays in the block's output; VST 3's `performEdit` alone is an edit.
fn a_lone_value(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = id::GAIN;
    let out = edit(context, &mut controller, &mut processor, trigger::EDIT_LONE);
    match out {
        Some(out) => {
            assert_eq!(written(&out), [(gain, 0.125)]);
            assert_eq!(controller.take_notices(), []);
        }
        None => assert_eq!(controller.take_notices(), [value(gain, 0.125)]),
    }
    end(controller, processor);
}

/// The way of a user's edit: made while the plugin plays, and not while a host loads a state.
fn while_it_plays(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = id::GAIN;
    // Restoring the script edits nothing: the set of `Mode` does, with the plugin running.
    trigger_controller(&mut controller, 0, trigger::EDIT_AT_SET, None);
    assert_eq!(controller.take_notices(), []);
    controller
        .set(ParamId::new(id::MODE), n(1.0 / 3.0))
        .expect("a value");
    controller.wait_for_the_controller();
    run(&mut processor);
    assert_eq!(controller.take_notices(), [value(gain, 0.125)]);
    run(&mut processor);
    assert_eq!(controller.pending(), []);
    let has = controller.value(ParamId::new(gain)).expect("a value");
    assert_eq!(has, n(0.125));
    end(controller, processor);
}

/// An edit the unit made before a state is restored, and that the app has not taken, is not
/// lost: in this process it is told, and through a server the newest of its parameter is.
fn edit_not_read_before_a_restore(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let plain = controller.save(StatePurpose::Project).expect("a save");
    trigger_controller(&mut controller, 0, trigger::EDIT_AT_SET, None);
    assert_eq!(controller.take_notices(), []);
    controller
        .set(ParamId::new(id::MODE), n(1.0 / 3.0))
        .expect("a value");
    controller.wait_for_the_controller();
    run(&mut processor);
    controller
        .restore(&plain, StatePurpose::Project)
        .expect("a restore");
    let notices = controller.take_notices();
    let told: Vec<&Notice> = notices
        .iter()
        .filter(|notice| matches!(notice, Notice::Edit { id, .. } if id.get() == id::GAIN))
        .collect();
    // The unit reports what the state loaded too, and a server's client keeps the newest edit of a
    // parameter alone: what an app relies on is that the edits end in what the parameter reads.
    let reads = controller.value(ParamId::new(id::GAIN)).expect("a value");
    let newest = value(id::GAIN, reads.get());
    assert_eq!(told.last(), Some(&&newest), "{notices:?}");
    if matches!(controller, Controller::Local(..)) {
        assert!(told.contains(&&value(id::GAIN, 0.125)), "{notices:?}");
    }
    end(controller, processor);
}

fn written(out: &Output) -> Vec<(u32, f64)> {
    out.params()
        .iter()
        .map(|p| (p.value.id.get(), p.value.value.get()))
        .collect()
}

/// VST 3 tells each gesture; CLAP's gestures of one parameter between two takes are one.
fn two_gestures(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = id::GAIN;
    edit(
        context,
        &mut controller,
        &mut processor,
        trigger::EDIT_TWICE,
    );
    let expected = if clap(context.format) {
        vec![begin(gain), value(gain, 0.5), done(gain)]
    } else {
        vec![
            begin(gain),
            value(gain, 0.25),
            done(gain),
            begin(gain),
            value(gain, 0.5),
            done(gain),
        ]
    };
    assert_eq!(controller.take_notices(), expected);
    end(controller, processor);
}

/// VST 3 keeps the order of the calls; CLAP's parameters are in id order.
fn interleaved(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let (gain, tone) = (id::GAIN, id::TONE);
    edit(
        context,
        &mut controller,
        &mut processor,
        trigger::EDIT_INTERLEAVED,
    );
    if context.format == Format::Au {
        // Apple's observers keep the order of one parameter's changes and none between parameters.
        let notices = controller.take_notices();
        for (param, at) in [(gain, 0.75), (tone, 0.25)] {
            let of: Vec<_> = notices
                .iter()
                .filter(|n| matches!(n, Notice::Edit { id, .. } if id.get() == param))
                .cloned()
                .collect();
            let gesture = [begin(param), value(param, at), done(param)];
            assert_eq!(of, gesture, "{notices:?}");
        }
        assert_eq!(notices.len(), 6, "{notices:?}");
        end(controller, processor);
        return;
    }
    let expected = if clap(context.format) {
        [
            begin(gain),
            value(gain, 0.75),
            done(gain),
            begin(tone),
            value(tone, 0.25),
            done(tone),
        ]
    } else {
        [
            begin(tone),
            begin(gain),
            value(gain, 0.75),
            done(gain),
            value(tone, 0.25),
            done(tone),
        ]
    };
    assert_eq!(controller.take_notices(), expected);
    end(controller, processor);
}

fn mixed(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = id::GAIN;
    let out = edit(
        context,
        &mut controller,
        &mut processor,
        trigger::EDIT_MIXED,
    );
    let mut expected = vec![begin(gain), value(gain, 0.25), done(gain)];
    match out {
        Some(out) => assert_eq!(written(&out), [(gain, 0.125), (gain, 0.5)]),
        // Each value is told, in the order of the unit's events.
        None if context.format == Format::Au => {
            expected.insert(0, value(gain, 0.125));
            expected.push(value(gain, 0.5));
        }
        // The binding keeps the latest value alone, which came after the gesture.
        None => expected.push(value(gain, 0.5)),
    }
    assert_eq!(controller.take_notices(), expected);
    end(controller, processor);
}

/// A CLAP gesture is known to the processor when its block has run, a VST 3 one when the edits are read: a take in
/// process, and in a server as they happen, before any take of the app's.
fn in_gesture(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let (gain, tone) = (ParamId::new(id::GAIN), ParamId::new(id::TONE));
    let known_at_once = clap(context.format) || matches!(context.hosting, Hosting::Server(_));
    assert!(!processor.in_gesture(gain));
    edit(context, &mut controller, &mut processor, trigger::EDIT_OPEN);
    assert_eq!(processor.in_gesture(gain), known_at_once);
    assert_gestures(context, &mut processor, &[(gain, true)]);
    let _ = controller.take_notices();
    assert!(processor.in_gesture(gain));
    assert!(!processor.in_gesture(tone));
    assert!(!processor.in_gesture(ParamId::new(1234)));
    edit(context, &mut controller, &mut processor, trigger::EDIT_END);
    assert_eq!(processor.in_gesture(gain), !known_at_once);
    assert_gestures(context, &mut processor, &[(gain, false)]);
    let _ = controller.take_notices();
    assert!(!processor.in_gesture(gain));
    end(controller, processor);
}

/// Takes the processor's gestures, which allocates nothing: a CLAP plugin's blocks report `changed`, and a VST 3
/// plugin's none. A server's processor has no such call.
fn assert_gestures(
    context: &CaseContext<'_>,
    processor: &mut Processor<f32>,
    changed: &[(ParamId, bool)],
) {
    if matches!(context.hosting, Hosting::Server(_)) {
        return;
    }
    let mut taken = [(ParamId::new(0), false); 4];
    let mut count = 0;
    assert_no_alloc::assert_no_alloc(|| {
        processor.take_gestures(|id, open| {
            taken[count] = (id, open);
            count += 1;
        });
    });
    let expected: &[_] = if clap(context.format) { changed } else { &[] };
    assert_eq!(&taken[..count], expected);
}

fn pushed_during_a_gesture(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    edit(context, &mut controller, &mut processor, trigger::EDIT_OPEN);
    let _ = controller.take_notices();
    // What the edit owes the processor goes first.
    run(&mut processor);
    assert!(processor.in_gesture(ParamId::new(id::GAIN)));
    push_value(&mut processor, 5, id::GAIN, 0.375);
    run(&mut processor);
    let at_five: Vec<(u32, f64)> = param_changes(&mut controller)
        .into_iter()
        .filter(|p| p.2 == 5)
        .map(|p| (p.0, p.1))
        .collect();
    assert_eq!(
        at_five,
        [(id::GAIN, spec::sent(context.format, id::GAIN, 0.375))]
    );
    end(controller, processor);
}

/// CLAP's reset clears the processing state and says nothing of gestures; VST 3 has no reset call at all.
fn reset_keeps_a_gesture(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = ParamId::new(id::GAIN);
    edit(context, &mut controller, &mut processor, trigger::EDIT_OPEN);
    let _ = controller.take_notices();
    run(&mut processor);
    reset(&mut processor);
    assert!(processor.in_gesture(gain));
    edit(context, &mut controller, &mut processor, trigger::EDIT_END);
    assert_eq!(controller.take_notices(), [done(id::GAIN)]);
    end(controller, processor);
}

/// An edit made before a level was raised still stands after it.
fn after_the_levels(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = id::GAIN;
    edit(
        context,
        &mut controller,
        &mut processor,
        trigger::EDIT_GESTURE,
    );
    // Apple's interface has no dirty state: the level is that every value changed.
    let (told, level) = match context.format {
        Format::Clap | Format::Vst3 => (trigger::DIRTY, Notice::StateDirty),
        Format::Au => (
            trigger::VALUES,
            Notice::ParamsChanged {
                values: true,
                info: false,
            },
        ),
    };
    trigger_controller(&mut controller, 0, told, None);
    assert_eq!(
        controller.take_notices(),
        [level, begin(gain), value(gain, 0.5), done(gain)]
    );
    end(controller, processor);
}

/// CLAP has a record for each declared parameter alone, so the three events are refused. VST 3's are told as they came,
/// and the value goes no further.
fn undeclared(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let out = edit(
        context,
        &mut controller,
        &mut processor,
        trigger::EDIT_UNDECLARED,
    );
    match out {
        Some(out) => {
            assert_eq!(out.losses(), Losses::refused(3));
            assert_eq!(out.params(), []);
            assert_eq!(controller.take_notices(), []);
        }
        None => assert_eq!(
            controller.take_notices(),
            [begin(99), value(99, 0.5), done(99)]
        ),
    }
    assert!(!processor.in_gesture(ParamId::new(99)));
    assert!(!pending(&controller).iter().any(|v| v.0 == 99));
    end(controller, processor);
}

/// Blocks that edit, a query of the gesture and a reset between them: nothing is allocated.
fn nothing_allocates(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let inputs = [main_signal::<f32>(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    let mut out = Output::new(&Capacity::default());
    let told = [
        trigger::EDIT_OPEN,
        trigger::EDIT_AGAIN,
        trigger::EDIT_END,
        trigger::EDIT_MIXED,
        trigger::EDIT_INTERLEAVED,
    ];
    for told in told {
        // The block gives a CLAP test plugin the trigger, and it writes its edits in it; a VST 3 one has edited
        // already, and the block gives its processor the values.
        if clap(context.format) {
            script(&mut controller, told);
        } else {
            trigger_controller(&mut controller, 0, told, None);
            assert!(!controller.take_notices().is_empty());
        }
        on_audio_thread(|| {
            run_block(&mut processor, &mut out, &inputs, &mut outputs).expect("a block");
            assert_no_alloc::assert_no_alloc(|| {
                let _ = processor.in_gesture(ParamId::new(id::GAIN));
                processor.reset().expect("a reset");
            });
        });
    }
    if clap(context.format) {
        assert!(!controller.take_notices().is_empty(), "no block edited");
    }
    end(controller, processor);
}

fn a_failed_block(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    crate::cases::configure_controller(&mut controller, spec::script::REFUSE_PROCESS);
    script(&mut controller, trigger::EDIT_GESTURE);
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    let mut out = Output::new(&Capacity::default());
    on_audio_thread(|| run_block(&mut processor, &mut out, &inputs, &mut outputs))
        .expect_err("a failing block");
    let gain = id::GAIN;
    assert_eq!(
        controller.take_notices(),
        [begin(gain), value(gain, 0.5), done(gain)]
    );
    end(controller, processor);
}

/// A steady time that goes back is refused before the plugin runs: the last block's edits are not read again.
fn a_refused_block(context: &CaseContext<'_>) {
    use crate::process::block;
    let (mut controller, mut processor) = start(context, 0);
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    script(&mut controller, trigger::EDIT_OPEN);
    block(&mut processor, FRAMES, Some(1000), &inputs, &mut outputs).expect("a block");
    assert_eq!(controller.take_notices().len(), 2);
    block(&mut processor, FRAMES, Some(0), &inputs, &mut outputs).expect_err("time went back");
    assert_eq!(controller.take_notices(), []);
    end(controller, processor);
}

fn out_of_turn(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = id::GAIN;
    let mut lost = |controller: &mut Controller, told| {
        script(controller, told);
        run(&mut processor).losses()
    };
    assert_eq!(lost(&mut controller, trigger::EDIT_OPEN), Losses::ZERO);
    assert_eq!(lost(&mut controller, trigger::EDIT_OPEN), Losses::lost(1));
    assert_eq!(controller.take_notices(), [begin(gain), value(gain, 0.75)]);
    assert_eq!(lost(&mut controller, trigger::EDIT_END), Losses::ZERO);
    assert_eq!(lost(&mut controller, trigger::EDIT_END), Losses::lost(1));
    assert_eq!(controller.take_notices(), [done(gain)]);
    end(controller, processor);
}

fn reaches_the_processor(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::EDIT_LONE, None);
    // A server reads the edit as it happens, and its client has it as pending before any take.
    let early = match context.hosting {
        Hosting::InProcess => vec![],
        Hosting::Server(_) => owed(context.format, vec![(id::GAIN, 0.125)]),
    };
    assert_eq!(pending(&controller), early, "before the take");
    assert_eq!(controller.take_notices(), [value(id::GAIN, 0.125)]);
    assert_eq!(
        pending(&controller),
        owed(context.format, vec![(id::GAIN, 0.125)])
    );
    near(&mut controller, id::GAIN, 0.125);
    run(&mut processor);
    let given = owed(context.format, vec![(id::GAIN, 0.125)]);
    assert_eq!(changes(&mut controller), given);
    assert_eq!(pending(&controller), []);
    end(controller, processor);
}

fn hidden_and_read_only(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let (hidden, meter) = (id::HIDDEN, id::METER);
    trigger_controller(&mut controller, 0, trigger::EDIT_HIDDEN, None);
    assert_eq!(
        controller.take_notices(),
        [value(meter, 0.5), value(hidden, 1.0)]
    );
    let told = vec![(meter, 0.5), (hidden, 1.0)];
    assert_eq!(pending(&controller), owed(context.format, told.clone()));
    run(&mut processor);
    let mut given = changes(&mut controller);
    given.sort_by_key(|p| p.0);
    assert_eq!(given, owed(context.format, told));
    end(controller, processor);
}

/// The edit is older than the value set, so the processor is given the value set, although the edit is read later.
fn set_after_an_edit(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::EDIT_LONE, None);
    controller
        .set(ParamId::new(id::GAIN), n(0.875))
        .expect("a value");
    let given = match context.sets_at_the_call() {
        true => vec![],
        false => vec![(id::GAIN, 0.875)],
    };
    assert_eq!(controller.take_notices(), [value(id::GAIN, 0.125)]);
    assert_eq!(pending(&controller), given);
    near(&mut controller, id::GAIN, 0.875);
    run(&mut processor);
    let given: Vec<_> = given
        .iter()
        .map(|&(id, value)| (id, spec::sent(context.format, id, value)))
        .collect();
    assert_eq!(changes(&mut controller), given);
    end(controller, processor);
}

/// The unit has its own edit: a value given to the processor before it does not follow it.
fn edit_after_a_value(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = ParamId::new(id::GAIN);
    if context.sets_at_the_call() {
        let value = n(0.875);
        processor
            .set_value(ParamChange { id: gain, value })
            .expect("a value");
    } else {
        controller.set(gain, n(0.875)).expect("a value");
    }
    trigger_controller(&mut controller, 0, trigger::EDIT_LONE, None);
    assert_eq!(controller.take_notices(), [value(id::GAIN, 0.125)]);
    assert!(!processor.has_pending_values());
    run(&mut processor);
    assert_eq!(changes(&mut controller), []);
    near(&mut controller, id::GAIN, 0.125);
    end(controller, processor);
}

fn the_echo(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::EDIT_ECHO, None);
    controller
        .set(ParamId::new(id::GAIN), n(0.875))
        .expect("a value");
    assert_eq!(controller.take_notices(), []);
    end(controller, processor);
}

fn activated_with_trigger(context: &CaseContext<'_>, told: u8) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, told);
    let (mut controller, mut processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    let gain = id::GAIN;
    assert_eq!(
        controller.take_notices(),
        [begin(gain), value(gain, 0.5), done(gain)]
    );
    assert_eq!(
        pending(&controller),
        owed(context.format, vec![(gain, 0.5)])
    );
    near(&mut controller, gain, 0.5);
    run(&mut processor);
    let given = owed(context.format, vec![(gain, 0.5)]);
    assert_eq!(changes(&mut controller), given);
    end(controller, processor);
}

fn before_activation(context: &CaseContext<'_>) {
    activated_with_trigger(context, trigger::EDIT_GESTURE);
}

fn during_activation(context: &CaseContext<'_>) {
    activated_with_trigger(context, trigger::EDIT_AT_ACTIVATION);
}

fn a_group(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, 0);
    let (gain, tone) = (id::GAIN, id::TONE);
    trigger_controller(&mut controller, 0, trigger::EDIT_GROUP, None);
    assert_eq!(
        controller.take_notices(),
        [
            Notice::EditGroupBegin,
            begin(gain),
            value(gain, 0.25),
            done(gain),
            begin(tone),
            value(tone, 0.75),
            done(tone),
            Notice::EditGroupEnd,
        ]
    );
    end(controller, processor);
}

fn a_group_of_values(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::EDIT_GROUP_VALUES, None);
    assert_eq!(
        controller.take_notices(),
        [
            Notice::EditGroupBegin,
            value(id::GAIN, 0.25),
            value(id::TONE, 0.75),
            Notice::EditGroupEnd,
        ]
    );
    end(controller, processor);
}

fn the_editor(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::OPEN_EDITOR, None);
    assert_eq!(controller.take_notices(), [Notice::EditorRequested]);
    assert_eq!(controller.take_notices(), []);
    end(controller, processor);
}

/// A CLAP plugin that is not active asks for a flush to hand over its user's edit: the take runs it, or the
/// deactivation, whether or not a take has told the app, and no flush
/// is left for the app. VST 3 performs the edit at once.
fn flushed(context: &CaseContext<'_>) {
    let gain = id::GAIN;
    let edit = [begin(gain), value(gain, 0.5), done(gain)];
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::EDIT_AT_FLUSH);
    assert_eq!(plugin.take_notices(), edit);
    assert_eq!(plugin.take_notices(), []);
    plugin.close().expect("a close");

    let (mut controller, processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::EDIT_AT_FLUSH, None);
    let deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    // A server has told the app of CLAP's request already, as it does of everything as the plugin raises it.
    let mut told = deactivated.notices;
    if clap(context.format) && matches!(context.hosting, Hosting::Server(_)) {
        assert_eq!(told.first(), Some(&Notice::FlushRequested), "{told:?}");
        told.remove(0);
    }
    assert_eq!(told, edit);
    deactivated.plugin.close().expect("a close");
}

/// The edits of an inactive plugin's user are taken with their values, and an activation is not given them again.
fn inactive(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::EDIT_GESTURE);
    let gain = id::GAIN;
    assert_eq!(
        plugin.take_notices(),
        [begin(gain), value(gain, 0.5), done(gain)]
    );
    assert_eq!(plugin.take_notices(), []);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    assert_eq!(controller.take_notices(), []);
    assert_eq!(pending(&controller), []);
    end(controller, processor);
}

/// An edit no take returned comes back from the deactivation, its value among those the processor was not given.
fn not_taken(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::EDIT_GESTURE, None);
    let deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    let gain = id::GAIN;
    assert_eq!(
        deactivated.notices,
        [begin(gain), value(gain, 0.5), done(gain)]
    );
    // VST 3 gives the plugin the value in a flush before it is deactivated.
    let pending: &[_] = match context.format {
        Format::Au | Format::Vst3 => &[],
        Format::Clap => &[(ParamId::new(gain), n(0.5))],
    };
    assert_eq!(deactivated.pending, pending);
    if context.format == Format::Vst3 {
        let mut plugin = deactivated.plugin;
        assert_eq!(last_given(&mut plugin, gain), Some(0.5));
    }
}
