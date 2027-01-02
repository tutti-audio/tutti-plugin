//! The cases of `Processor::flush`: the values set while no block runs, and what the plugin writes back. Every flush
//! runs inside `assert_no_alloc`, on a thread that is not the plugin's.
//!
//! What the test plugin records of a flush is the format's: CLAP's `params.flush` is one `Flush` record, and VST 3's is
//! a `Block` of no frames, with `setProcessing` around it when it was not processing.

use crate::hosting::{Controller, Processor};
use assert_no_alloc::assert_no_alloc;
use tutti_plugin_host::Output;
use tutti_plugin_types::ProcessError;
use tutti_plugin_types::{Capacity, ErrorKind, ParamChange, ParamId, StatePurpose};
use tutti_shared_plugin::transcript::{Kind, Record};
use tutti_units::Losses;

use crate::Format;
use crate::cases::{
    Case, CaseContext, chain, close, controller_transcripts, deactivate, load, transcripts,
    trigger_controller,
};
use crate::events::{
    change, count, n, notes, on, param_changes, push, push_value, reset, start, start_with,
};
use crate::process::{Audio, block, end, layout, main_signal, on_audio_thread, setup};
use crate::spec::{id, script, sent, trigger};

const FRAMES: usize = 64;

/// The cases of a flush.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    // Apple's interface takes a scheduled value only when it renders, so a flush does nothing and cannot fail.
    if format == Format::Au {
        return vec![
            ("a_flush_leaves_a_value_for_the_next_block", leaves_values),
            ("a_flush_leaves_what_was_pushed", leaves_pushes),
            ("a_flush_after_a_reset_owes_the_note_offs", after_a_reset),
            ("a_block_of_no_frames_is_refused", no_frames),
        ];
    }
    let mut list: Vec<(&'static str, Case)> = vec![
        (
            "a_value_set_while_no_block_runs_reaches_the_plugin",
            reaches_the_plugin,
        ),
        ("a_flush_after_a_block_leaves_processing_on", after_a_block),
        ("a_flush_leaves_what_was_pushed", leaves_what_was_pushed),
        (
            "a_flush_with_nothing_waiting_calls_the_plugin",
            nothing_waiting,
        ),
        (
            "what_the_plugin_writes_in_a_flush_arrives",
            what_the_plugin_writes,
        ),
        ("a_flush_after_a_reset_owes_the_note_offs", after_a_reset),
        (
            "a_flush_after_a_restore_gives_nothing_set_before_it",
            after_a_restore,
        ),
        ("a_flush_without_a_controller_is_gone", gone),
        ("a_flush_on_the_plugins_main_thread_is_refused", main_thread),
        ("values_past_the_room_go_in_later_flushes", past_the_room),
        (
            "a_pushed_change_outlasts_a_value_that_had_no_room",
            outlasted_by_a_push,
        ),
        ("a_block_of_no_frames_is_refused", no_frames),
        ("a_flush_serves_an_f64_activation", in_f64),
    ];
    list.extend(format_cases(format));
    list
}

fn format_cases(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        Format::Clap => vec![
            ("a_gesture_spans_two_flushes", a_gesture),
            ("a_request_for_a_flush_is_told_once", requested),
            ("a_flush_without_parameters_calls_nothing", no_parameters),
            (
                "a_request_told_and_not_answered_is_flushed_at_the_deactivation",
                told_and_not_answered,
            ),
            (
                "a_request_is_flushed_at_the_deactivation_after_a_block_too",
                flushed_after_a_block,
            ),
        ],
        Format::Au => vec![],
        Format::Vst3 => vec![
            ("a_refused_flush_keeps_its_values", a_refused_flush),
            ("a_refused_stop_after_a_flush_loses_nothing", a_refused_stop),
            (
                "a_deactivation_flushes_what_waits_once",
                flushed_at_the_deactivation,
            ),
            (
                "a_deactivation_with_nothing_waiting_calls_no_flush",
                nothing_to_flush_at_the_deactivation,
            ),
            (
                "a_deactivation_leaves_pending_what_had_no_room",
                no_room_at_the_deactivation,
            ),
            (
                "a_refused_flush_at_the_deactivation_keeps_its_values",
                refused_at_the_deactivation,
            ),
        ],
    }
}

/// One flush on an audio thread, inside `assert_no_alloc`.
fn flush_into(processor: &mut Processor<f32>, out: &mut Output) -> Result<(), ProcessError> {
    on_audio_thread(|| assert_no_alloc(|| processor.flush(out)))
}

fn flush(processor: &mut Processor<f32>) -> Output {
    let mut out = Output::new(&Capacity::default());
    flush_into(processor, &mut out).unwrap_or_else(|e| panic!("a flush: {}", chain(&e)));
    out
}

fn run(processor: &mut Processor<f32>) {
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(
        processor,
        FRAMES,
        None,
        &[main_signal(2, FRAMES)],
        &mut outputs,
    )
    .expect("a block");
}

fn set(controller: &mut Controller, param: u32, value: f64) {
    controller
        .set(ParamId::new(param), n(value))
        .expect("a value");
}

fn pending(controller: &Controller) -> Vec<(u32, f64)> {
    controller
        .pending()
        .into_iter()
        .map(|(param, value)| (param.get(), value.get()))
        .collect()
}

fn written(out: &Output) -> Vec<(u32, f64, usize)> {
    out.params()
        .iter()
        .map(|p| (p.value.id.get(), p.value.value.get(), p.offset.get()))
        .collect()
}

/// The test plugin's records so far, of its component.
fn records(controller: &mut Controller) -> Vec<Record> {
    controller_transcripts(controller).swap_remove(0).records
}

/// The calls among the records from `before` on: processing's starts and stops, blocks and flushes.
fn calls(controller: &mut Controller, before: usize) -> Vec<Kind> {
    records(controller)[before..]
        .iter()
        .map(|r| r.kind)
        .filter(|kind| {
            matches!(
                kind,
                Kind::StartProcessing | Kind::StopProcessing | Kind::Block | Kind::Flush
            )
        })
        .collect()
}

fn of(records: &[Record], kind: Kind) -> Vec<(u32, f64)> {
    records
        .iter()
        .filter(|r| r.kind == kind)
        .map(|r| (r.id, r.value))
        .collect()
}

/// What a flush of a plugin that is not processing is made of.
fn first_flush_calls(format: Format) -> Vec<Kind> {
    match format {
        Format::Clap => vec![Kind::Flush],
        Format::Vst3 => vec![Kind::StartProcessing, Kind::Block, Kind::StopProcessing],
        Format::Au => vec![],
    }
}

/// What a flush of a processing plugin is made of.
fn flush_call(format: Format) -> Vec<Kind> {
    match format {
        Format::Clap => vec![Kind::Flush],
        Format::Vst3 => vec![Kind::Block],
        Format::Au => vec![],
    }
}

/// The value arrives once, at offset 0: in the flush, and not again with the next block. VST 3 is given no samples and
/// no channels.
fn reaches_the_plugin(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    set(&mut controller, id::GAIN, 0.25);
    let before = records(&mut controller).len();
    let out = flush(&mut processor);
    assert_eq!(written(&out), []);
    assert_eq!(pending(&controller), []);
    let gain = (id::GAIN, sent(context.format, id::GAIN, 0.25), 0);
    assert_eq!(param_changes(&mut controller), [gain]);
    assert_eq!(
        calls(&mut controller, before),
        first_flush_calls(context.format)
    );
    let flushed = records(&mut controller).split_off(before);
    match context.format {
        Format::Au => unreachable!("an Audio Unit has no flush"),
        Format::Clap => assert_eq!(of(&flushed, Kind::Flush), [(1, 1.0)]),
        Format::Vst3 => {
            assert_eq!(of(&flushed, Kind::Block), [(0, -1.0)]);
            // The main and aux inputs and the output.
            assert_eq!(
                of(&flushed, Kind::BusChannels),
                [(0, 0.0), (1, 0.0), (1 << 16, 0.0)]
            );
        }
    }
    assert_eq!(processor.counts().blocks_lost, Losses::ZERO);
    run(&mut processor);
    assert_eq!(param_changes(&mut controller), [gain]);
    end(controller, processor);
}

/// A value given to the processor waits through a flush, which calls nothing of the unit's, and goes with the next
/// block; one set on the controller is the unit's already.
fn leaves_values(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    if context.sets_at_the_call() {
        set(&mut controller, id::MODE, 1.0);
        assert_eq!(pending(&controller), []);
        processor
            .set_value(change(0, id::GAIN, 0.25).value)
            .expect("room");
    } else {
        set(&mut controller, id::GAIN, 0.25);
    }
    let before = records(&mut controller).len();
    let out = flush(&mut processor);
    assert_eq!(written(&out), []);
    if context.sets_at_the_call() {
        assert!(processor.has_pending_values());
    } else {
        // The request has carried it, and the unit has not taken it.
        assert_eq!(pending(&controller), [(id::GAIN, 0.25)]);
    }
    let flushed = records(&mut controller).split_off(before);
    assert_eq!(of(&flushed, Kind::Block), []);
    assert_eq!(param_changes(&mut controller), []);
    run(&mut processor);
    assert!(!processor.has_pending_values());
    assert_eq!(pending(&controller), []);
    let gain = (id::GAIN, sent(context.format, id::GAIN, 0.25), 0);
    assert_eq!(param_changes(&mut controller), [gain]);
    end(controller, processor);
}

fn after_a_block(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    run(&mut processor);
    set(&mut controller, id::GAIN, 0.25);
    let before = records(&mut controller).len();
    flush(&mut processor);
    assert_eq!(pending(&controller), []);
    assert_eq!(calls(&mut controller, before), flush_call(context.format));
    run(&mut processor);
    let mut expected = flush_call(context.format);
    expected.push(Kind::Block);
    assert_eq!(calls(&mut controller, before), expected);
    end(controller, processor);
}

/// As [`leaves_what_was_pushed`], for a flush that gives the plugin nothing.
fn leaves_pushes(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    push_value(&mut processor, 10, id::GAIN, 0.75);
    push(&mut processor, 5, on(60, None));
    flush(&mut processor);
    assert_eq!(param_changes(&mut controller), []);
    assert_eq!(notes(&mut controller), []);
    run(&mut processor);
    let gain = (id::GAIN, sent(context.format, id::GAIN, 0.75), 10);
    assert_eq!(param_changes(&mut controller), [gain]);
    let notes = notes(&mut controller);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!((notes[0].0, notes[0].3), (true, 5));
    end(controller, processor);
}

/// A pushed change and note wait for the next block and arrive at their offsets; neither is counted as dropped.
fn leaves_what_was_pushed(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    push_value(&mut processor, 10, id::GAIN, 0.75);
    push(&mut processor, 5, on(60, None));
    set(&mut controller, id::MODE, 1.0);
    controller.wait_for_the_controller();
    flush(&mut processor);
    let mode = (id::MODE, sent(context.format, id::MODE, 1.0), 0);
    assert_eq!(param_changes(&mut controller), [mode]);
    assert_eq!(notes(&mut controller), []);
    run(&mut processor);
    let gain = (id::GAIN, sent(context.format, id::GAIN, 0.75), 10);
    let given = param_changes(&mut controller);
    assert_eq!(given.last(), Some(&gain), "{given:?}");
    assert_eq!(
        given.iter().filter(|p| p.0 == id::MODE).count(),
        1,
        "{given:?}"
    );
    let notes = notes(&mut controller);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!((notes[0].0, notes[0].3), (true, 5));
    let counts = processor.counts();
    assert_eq!(counts.input_events_lost, Losses::ZERO);
    assert_eq!(counts.input_params_lost, Losses::ZERO);
    end(controller, processor);
}

fn nothing_waiting(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let before = records(&mut controller).len();
    flush(&mut processor);
    assert_eq!(
        calls(&mut controller, before),
        first_flush_calls(context.format)
    );
    assert_eq!(param_changes(&mut controller), []);
    end(controller, processor);
}

/// CLAP: the value of the script the flush delivers makes the test plugin write `Gain` with no gesture. VST 3: the test
/// plugin writes in any call fifteen events, `Gain` at offsets 0 and 1, `Tone` at 0 and a parameter it did not declare at
/// 3; a flush takes the two changes at offset 0.
fn what_the_plugin_writes(context: &CaseContext<'_>) {
    match context.format {
        Format::Au => unreachable!("an Audio Unit has no flush"),
        Format::Clap => {
            let (mut controller, mut processor) = start(context, 0);
            set(
                &mut controller,
                id::SCRIPT,
                f64::from(trigger::EDIT_LONE) / 255.0,
            );
            let out = flush(&mut processor);
            assert_eq!(written(&out), [(id::GAIN, 0.125, 0)]);
            assert_eq!(out.losses(), Losses::ZERO);
            assert_eq!(controller.take_notices(), []);
            end(controller, processor);
        }
        Format::Vst3 => {
            let (mut controller, mut processor) = start(context, script::EMIT);
            let mut out = flush(&mut processor);
            let expected = [(id::GAIN, 0.25, 0), (id::TONE, 0.5, 0)];
            assert_eq!(written(&out), expected);
            let refused = processor.counts().output_lost;
            // Its fifteen events, which a flush has no list for, and the two changes at other offsets.
            assert_eq!(refused, Losses::refused(17));
            assert_eq!(controller.take_notices(), []);
            for (param, value, _) in expected {
                let found = controller.value(ParamId::new(param)).expect("a value");
                assert_eq!(found.get(), value, "parameter {param}");
            }
            // The next flush replaces the list.
            flush_into(&mut processor, &mut out).expect("a flush");
            assert_eq!(written(&out), expected);
            end(controller, processor);
        }
    }
}

fn after_a_reset(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, script::NOTES);
    push(&mut processor, 3, on(60, None));
    run(&mut processor);
    reset(&mut processor);
    flush(&mut processor);
    let sounded = notes(&mut controller).len();
    assert_eq!(sounded, 1, "the note-on alone");
    run(&mut processor);
    let notes = notes(&mut controller);
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert_eq!((notes[1].0, notes[1].3), (false, 0));
    end(controller, processor);
}

fn after_a_restore(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let state = controller.save(StatePurpose::Project).expect("a save");
    set(&mut controller, id::GAIN, 0.25);
    controller
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    let before = records(&mut controller).len();
    flush(&mut processor);
    let flushed = records(&mut controller).split_off(before);
    assert_eq!(of(&flushed, Kind::ParamIn), []);
    end(controller, processor);
}

fn gone(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    set(&mut controller, id::GAIN, 0.25);
    drop(controller);
    let mut out = Output::new(&Capacity::default());
    let error = flush_into(&mut processor, &mut out).expect_err("the activation ended");
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    assert!(error.reason().starts_with("flush: "), "{error}");
    assert_eq!(processor.counts().blocks_lost, Losses::ZERO);
}

fn main_thread(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    set(&mut controller, id::GAIN, 0.25);
    let before = records(&mut controller).len();
    let mut out = Output::new(&Capacity::default());
    let error = assert_no_alloc(|| processor.flush(&mut out)).expect_err("not the audio thread");
    assert_eq!(error.kind(), ErrorKind::WrongThread, "{error}");
    assert_eq!(calls(&mut controller, before), []);
    assert_eq!(pending(&controller), [(id::GAIN, 0.25)]);
    end(controller, processor);
}

/// With room for two values a call, three go in two flushes, each once, and each is pending until it has gone.
fn past_the_room(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.param_changes = count(2);
    });
    let set_values = [(id::GAIN, 0.25), (id::MODE, 1.0), (id::TONE, 0.5)];
    for (param, value) in set_values {
        set(&mut controller, param, value);
    }
    controller.wait_for_the_controller();
    flush(&mut processor);
    assert_eq!(param_changes(&mut controller).len(), 2);
    // What the call gave the plugin is pending no more, and what had no room still is.
    assert_eq!(pending(&controller), [(id::TONE, 0.5)]);
    flush(&mut processor);
    assert_eq!(pending(&controller), []);
    let given: Vec<u32> = param_changes(&mut controller).iter().map(|p| p.0).collect();
    assert_eq!(given, [id::GAIN, id::MODE, id::TONE]);
    end(controller, processor);
}

/// A value set before a change of its parameter was pushed is the older of the two: with no room for
/// it in the block, it is not given after the pushed one either.
fn outlasted_by_a_push(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.param_changes = count(2);
    });
    set(&mut controller, id::GAIN, 0.25);
    set(&mut controller, id::MODE, 1.0);
    controller.wait_for_the_controller();
    // Room for one value beside the push: `Gain` goes, `Mode` does not.
    push_value(&mut processor, 0, id::MODE, 0.0);
    run(&mut processor);
    let taken = [
        (id::GAIN, sent(context.format, id::GAIN, 0.25), 0),
        (id::MODE, sent(context.format, id::MODE, 0.0), 0),
    ];
    assert_eq!(param_changes(&mut controller), taken);
    run(&mut processor);
    assert_eq!(param_changes(&mut controller), taken);
    assert_eq!(pending(&controller), []);
    assert!(!processor.has_pending_values());
    end(controller, processor);
}

/// A block of no frames is refused and counted, the plugin is not called and the value waits.
fn no_frames(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    // Where the controller sets at the call, what waits for a block there is the processor's.
    if context.sets_at_the_call() {
        let id = ParamId::new(id::GAIN);
        let value = n(0.25);
        processor
            .set_value(ParamChange { id, value })
            .expect("a value");
    } else {
        set(&mut controller, id::GAIN, 0.25);
    }
    let before = records(&mut controller).len();
    let mut outputs = [Audio::unwritten(2, 0)];
    let error =
        block(&mut processor, 0, None, &[main_signal(2, 0)], &mut outputs).expect_err("no frames");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert!(error.reason().contains("`flush`"), "{error}");
    assert_eq!(processor.counts().blocks_lost, Losses::refused(1));
    assert_eq!(calls(&mut controller, before), []);
    assert!(processor.has_pending_values());
    if !context.sets_at_the_call() {
        assert_eq!(pending(&controller), [(id::GAIN, 0.25)]);
    }
    end(controller, processor);
}

fn in_f64(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = load(context)
        .activate::<f64>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    set(&mut controller, id::GAIN, 0.25);
    controller.wait_for_the_controller();
    let mut out = Output::new(&Capacity::default());
    let flushed = on_audio_thread(|| assert_no_alloc(|| processor.flush(&mut out)));
    if let Err(error) = flushed {
        panic!("a flush: {}", chain(&error));
    }
    assert_eq!(pending(&controller), []);
    let gain = (id::GAIN, sent(context.format, id::GAIN, 0.25), 0);
    assert_eq!(param_changes(&mut controller), [gain]);
    end(controller, processor);
}

/// A CLAP gesture begun in one flush and ended in the next is told as edits and seen by `in_gesture`.
fn a_gesture(context: &CaseContext<'_>) {
    use tutti_plugin_types::{EditKind, Notice};

    let (mut controller, mut processor) = start(context, 0);
    let gain = ParamId::new(id::GAIN);
    let edit = |kind| Notice::Edit { id: gain, kind };
    set(
        &mut controller,
        id::SCRIPT,
        f64::from(trigger::EDIT_OPEN) / 255.0,
    );
    let out = flush(&mut processor);
    assert_eq!(written(&out), [], "a gestured value is an edit alone");
    assert!(processor.in_gesture(gain));
    assert_eq!(
        controller.take_notices(),
        [edit(EditKind::Begin), edit(EditKind::Value(n(0.75)))]
    );
    set(
        &mut controller,
        id::SCRIPT,
        f64::from(trigger::EDIT_END) / 255.0,
    );
    flush(&mut processor);
    assert!(!processor.in_gesture(gain));
    assert_eq!(controller.take_notices(), [edit(EditKind::End)]);
    end(controller, processor);
}

fn requested(context: &CaseContext<'_>) {
    use tutti_plugin_types::Notice;

    let (mut controller, mut processor) = start(context, 0);
    assert_eq!(controller.take_notices(), []);
    trigger_controller(&mut controller, 0, trigger::FLUSH, None);
    assert_eq!(controller.take_notices(), [Notice::FlushRequested]);
    assert_eq!(controller.take_notices(), []);
    let before = records(&mut controller).len();
    flush(&mut processor);
    assert_eq!(calls(&mut controller, before), [Kind::Flush]);
    assert_eq!(controller.take_notices(), []);
    end(controller, processor);
}

fn told_and_not_answered(context: &CaseContext<'_>) {
    use tutti_plugin_types::Notice;

    let (mut controller, mut processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::EDIT_AT_FLUSH, None);
    assert_eq!(controller.take_notices(), [Notice::FlushRequested]);
    // A block the processor refuses calls no plugin.
    let inputs = [main_signal(2, 0)];
    let mut outputs = [Audio::unwritten(2, 0)];
    block(&mut processor, 0, None, &inputs, &mut outputs).expect_err("no frames");
    let deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    let edits = deactivated
        .notices
        .iter()
        .filter(|notice| matches!(notice, Notice::Edit { .. }))
        .count();
    assert_eq!(edits, 3, "{:?}", deactivated.notices);
    deactivated.plugin.close().expect("a close");
}

fn flushed_after_a_block(context: &CaseContext<'_>) {
    use tutti_plugin_types::Notice;

    let (mut controller, mut processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::FLUSH, None);
    assert_eq!(controller.take_notices(), [Notice::FlushRequested]);
    let flushes = |records: &[Record]| of(records, Kind::Flush).len();
    let before = flushes(&records(&mut controller));
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(&mut processor, FRAMES, None, &inputs, &mut outputs).expect("a block");
    // The block may have answered the request, which is not looked at.
    let mut plugin = deactivate(controller, processor);
    assert_eq!(
        flushes(&transcripts(&mut plugin).swap_remove(0).records),
        before + 1
    );
    close(plugin);
}

fn no_parameters(context: &CaseContext<'_>) {
    // Under this name the test plugin has no `clap.params`.
    let path = context.plugin_files.dir().join("no-params.clap");
    std::fs::copy(context.plugin_files.file(context.format), &path)
        .expect("a copy of the test plugin");
    let id = crate::spec::plugin_id(context.format);
    let plugin = crate::cases::try_load(context, &path, &id, None)
        .unwrap_or_else(|e| panic!("the plugin without parameters does not load: {e}"));
    let (mut controller, mut processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    let before = records(&mut controller).len();
    let out = flush(&mut processor);
    assert_eq!(written(&out), []);
    assert_eq!(calls(&mut controller, before), []);
    end(controller, processor);
}

/// A plugin that fails the call has its values again with the next block, and processing is stopped again.
fn a_refused_flush(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::REFUSE_FLUSH, None);
    set(&mut controller, id::GAIN, 0.25);
    let before = records(&mut controller).len();
    let mut out = Output::new(&Capacity::default());
    let error = flush_into(&mut processor, &mut out).expect_err("the plugin refuses");
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert_eq!(error.reason(), "flush: the parameters were not flushed");
    assert!(std::error::Error::source(&error).is_some(), "{error:?}");
    assert_eq!(processor.counts().blocks_lost, Losses::ZERO);
    assert_eq!(pending(&controller), [(id::GAIN, 0.25)]);
    assert_eq!(
        calls(&mut controller, before),
        first_flush_calls(context.format)
    );
    let before = records(&mut controller).len();
    run(&mut processor);
    let block = records(&mut controller).split_off(before);
    assert_eq!(of(&block, Kind::ParamIn), [(id::GAIN, 0.25)]);
    assert_eq!(pending(&controller), []);
    end(controller, processor);
}

/// A plugin that took the values and will not stop has them, what it wrote is in the output, and it is left processing.
fn a_refused_stop(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, script::EMIT);
    trigger_controller(&mut controller, script::EMIT, trigger::REFUSE_STOP, None);
    set(&mut controller, id::MODE, 1.0);
    controller.wait_for_the_controller();
    let mut out = Output::new(&Capacity::default());
    let error = flush_into(&mut processor, &mut out).expect_err("the plugin will not stop");
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert_eq!(error.reason(), "flush: processing did not stop");
    assert_eq!(pending(&controller), []);
    assert_eq!(param_changes(&mut controller), [(id::MODE, 1.0, 0)]);
    assert_eq!(written(&out), [(id::GAIN, 0.25, 0), (id::TONE, 0.5, 0)]);
    let before = records(&mut controller).len();
    flush(&mut processor);
    assert_eq!(calls(&mut controller, before), [Kind::Block]);
    trigger_controller(&mut controller, 0, 0, None);
    end(controller, processor);
}

/// The records of a deactivated plugin from `before` on.
fn records_since(plugin: &mut crate::hosting::Plugin, before: usize) -> Vec<Record> {
    transcripts(plugin).swap_remove(0).records.split_off(before)
}

/// VST 3 reads a plugin's parameters as it is activated and has no flush for an inactive one: what waits is given while
/// it still is active, in one `process` of no frames inside `setProcessing`, and nothing of it again.
fn flushed_at_the_deactivation(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    run(&mut processor);
    set(&mut controller, id::GAIN, 0.25);
    let before = records(&mut controller).len();
    let deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    assert_eq!(deactivated.pending, []);
    let mut plugin = deactivated.plugin;
    let calls = records_since(&mut plugin, before);
    assert_eq!(of(&calls, Kind::ParamIn), [(id::GAIN, 0.25)]);
    assert_eq!(of(&calls, Kind::Block), [(0, -1.0)]);
    let processing: Vec<Kind> = calls
        .iter()
        .map(|r| r.kind)
        .filter(|kind| {
            matches!(
                kind,
                Kind::StartProcessing | Kind::StopProcessing | Kind::Block
            )
        })
        .collect();
    assert_eq!(processing, [Kind::Block, Kind::StopProcessing]);
    let before = records_since(&mut plugin, 0).len();
    let (mut controller, mut processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    run(&mut processor);
    let after = records(&mut controller).split_off(before);
    assert_eq!(of(&after, Kind::ParamIn), []);
    end(controller, processor);
}

fn nothing_to_flush_at_the_deactivation(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, 0);
    let before = records(&mut controller).len();
    let mut plugin = deactivate(controller, processor);
    let calls = records_since(&mut plugin, before);
    assert_eq!(of(&calls, Kind::Block), []);
    assert_eq!(of(&calls, Kind::StartProcessing), []);
    close(plugin);
}

/// One flush, however much waits: the rest is `Deactivated::pending`, and the next activation gives it.
fn no_room_at_the_deactivation(context: &CaseContext<'_>) {
    let (mut controller, processor) = start_with(context, 0, |setup| {
        setup.capacity.param_changes = count(2);
    });
    for (param, value) in [(id::GAIN, 0.25), (id::MODE, 1.0), (id::TONE, 0.5)] {
        set(&mut controller, param, value);
    }
    controller.wait_for_the_controller();
    let before = records(&mut controller).len();
    let deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    let left: Vec<(u32, f64)> = deactivated
        .pending
        .iter()
        .map(|(param, value)| (param.get(), value.get()))
        .collect();
    assert_eq!(left, [(id::TONE, 0.5)]);
    let mut plugin = deactivated.plugin;
    let calls = records_since(&mut plugin, before);
    assert_eq!(of(&calls, Kind::Block).len(), 1);
    let given: Vec<u32> = of(&calls, Kind::ParamIn).iter().map(|p| p.0).collect();
    assert_eq!(given, [id::GAIN, id::MODE]);
    let before = records_since(&mut plugin, 0).len();
    let (mut controller, mut processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    run(&mut processor);
    let after = records(&mut controller).split_off(before);
    let given: Vec<u32> = of(&after, Kind::ParamIn).iter().map(|p| p.0).collect();
    assert_eq!(given, [id::TONE]);
    end(controller, processor);
}

fn refused_at_the_deactivation(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::REFUSE_FLUSH, None);
    set(&mut controller, id::GAIN, 0.25);
    let before = records(&mut controller).len();
    let deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    assert_eq!(deactivated.pending, [(ParamId::new(id::GAIN), n(0.25))]);
    let mut plugin = deactivated.plugin;
    let calls = records_since(&mut plugin, before);
    assert_eq!(of(&calls, Kind::Block).len(), 1);
    assert_eq!(of(&calls, Kind::StopProcessing).len(), 1);
    close(plugin);
}
