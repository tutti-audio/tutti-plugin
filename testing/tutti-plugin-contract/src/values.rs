//! The cases of the parameter values: `Controller::{set, value, pending}` and the conversions, checked against what
//! the test plugin records it was given.

use std::num::NonZeroU32;
use std::thread;
use std::time::{Duration, Instant};

use crate::hosting::{Controller, Hosting, Plugin, Processor};
use tutti_plugin_types::{
    EditKind, ErrorKind, Notice, ParamChange, ParamFlags, ParamId, PresetLocation, ProcessMode,
    PushErrorKind, Report, Setup, StatePurpose, TrackInfo,
};
use tutti_shared_plugin::transcript::{self, Kind};
use tutti_units::{Losses, Normalized};

use crate::cases::{
    Case, CaseContext, close, configure, configure_controller, controller_transcripts, deactivate,
    last_given, load, refuse_flushes, trigger_controller,
};
use crate::process::{Audio, block, end, layout, main_signal, records, setup};
use crate::spec::trigger;
use crate::{Format, spec};

const FRAMES: usize = 64;

/// The cases of the values.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        (
            "a_value_reaches_the_plugin_at_the_next_block",
            a_value_reaches_the_plugin,
        ),
        pending_case(),
        (
            "a_stepped_value_is_sent_as_the_format_has_it",
            a_stepped_value,
        ),
        ("only_the_latest_value_is_sent", only_the_latest_is_sent),
        (
            "an_offline_block_after_a_restore_with_waiting_values_does_not_stall",
            an_offline_block_after_a_restore,
        ),
        (
            "the_processors_value_is_newer",
            the_processors_value_is_newer,
        ),
        (
            "the_processors_waiting_value_comes_back_at_the_deactivation",
            the_processors_value_comes_back,
        ),
        (
            "a_load_that_fails_keeps_the_processors_value",
            a_failed_load_keeps_the_processors_value,
        ),
        (
            "telling_the_edit_controller_gives_the_processor_nothing",
            telling_the_edit_controller,
        ),
        (
            "a_value_told_to_the_window_leaves_the_one_that_waits",
            telling_leaves_what_waits,
        ),
        (
            "a_value_that_cannot_be_set_is_an_error",
            refused_at_the_call,
        ),
        (
            "values_past_a_blocks_capacity_follow",
            values_past_capacity_follow,
        ),
        (
            "a_block_the_plugin_fails_keeps_its_values",
            a_failed_block_keeps_its_values,
        ),
        (
            "a_value_outside_the_range_is_not_passed_on",
            a_value_outside_the_range,
        ),
        (
            "what_takes_no_value_is_listed",
            what_takes_no_value_is_listed,
        ),
        ("conversions_are_the_test_plugins", conversions),
        ("an_answer_outside_the_range_is_malformed", wild_answers),
        (
            "an_active_plugin_lists_its_parameters",
            lists_its_parameters,
        ),
        (
            "values_set_together_are_reported_once_the_plugin_has_them",
            values_set_together_are_reported,
        ),
        (
            "a_reading_is_reported_with_what_was_set",
            a_reading_has_what_was_set,
        ),
        (
            "nothing_is_set_together_with_a_value_that_cannot_be",
            nothing_is_set_together,
        ),
        (
            "a_reading_and_a_mark_outlive_a_deactivation",
            reports_outlive_a_deactivation,
        ),
    ];
    // An Audio Unit has a value at the call, so a deactivation finds none waiting.
    if format != Format::Au {
        list.extend([
            (
                "a_value_left_pending_is_given_by_the_next_activation",
                pending_is_given_by_the_next_activation as Case,
            ),
            (
                "a_save_of_an_inactive_plugin_has_what_was_left_pending",
                a_save_has_what_was_left_pending,
            ),
            (
                "a_restore_of_an_inactive_plugin_replaces_what_was_left_pending",
                a_restore_replaces_what_was_left_pending,
            ),
        ]);
    }
    if format == Format::Au {
        // In process an Audio Unit's parameter is set at the call. A server adds the case it leaves out.
        let (pending, _) = pending_case();
        list.retain(|(name, _)| *name != pending);
        list.push(("a_value_is_the_units_at_the_call", set_at_the_call));
    }
    // A VST 3 parameter declared badly is not one of the plugin's at all.
    if format != Format::Vst3 {
        list.push((
            "nothing_is_set_together_with_a_parameter_declared_badly",
            nothing_is_set_with_a_bad_parameter,
        ));
    }
    list.extend(format_cases(format));
    list
}

/// The case a server also has for an Audio Unit, see [`CaseContext::sets_at_the_call`].
pub(crate) fn pending_case() -> (&'static str, Case) {
    (
        "a_value_is_pending_until_the_plugin_has_it",
        a_value_is_pending_until_delivered,
    )
}

fn format_cases(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        Format::Au => vec![
            ("a_range_of_one_value_is_set_and_read", a_units_range_of_one),
            (
                "a_value_the_audio_cannot_change_is_set_and_not_lost",
                set_outside_the_audio,
            ),
        ],
        // VST 3 has no plain range that could have equal ends.
        Format::Clap => vec![("a_range_of_one_value_sends_it", a_range_of_one_value)],
        Format::Vst3 => vec![
            (
                "a_refused_value_is_given_to_nobody",
                a_refused_value_is_given_to_nobody,
            ),
            (
                "a_refused_value_is_in_no_list_before_the_refusal_is_known",
                a_refused_value_is_in_no_list,
            ),
            (
                "an_edit_is_reported_before_a_reading_that_has_it",
                an_edit_comes_before_the_reading,
            ),
            (
                "a_knob_turned_after_a_restore_stands_over_its_values",
                a_knob_turned_after_a_restore,
            ),
            (
                "a_knob_turned_right_after_a_reactivation_is_taken",
                a_knob_right_after_a_reactivation,
            ),
            (
                "a_manual_parameter_is_edited_between_begin_and_end",
                a_manual_parameter_is_bracketed,
            ),
            (
                "a_hidden_parameter_is_read_only",
                a_hidden_parameter_is_read_only,
            ),
        ],
    }
}

fn id(raw: u32) -> ParamId {
    ParamId::new(raw)
}

fn n(value: f64) -> Normalized {
    Normalized::new(value).expect("a normalized value")
}

/// The test plugin scripted with `word` and activated with the default layout, with `change` made to the setup.
fn start_with(
    context: &CaseContext<'_>,
    word: u32,
    change: impl FnOnce(&mut Setup),
) -> (Controller, Processor<f32>) {
    let mut plugin = load(context);
    configure(&mut plugin, word);
    let mut setup = setup(layout(context, false));
    change(&mut setup);
    plugin
        .activate::<f32>(setup)
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"))
}

fn start(context: &CaseContext<'_>, word: u32) -> (Controller, Processor<f32>) {
    start_with(context, word, |_| {})
}

/// The reports up to the first that `is_last` says yes to, waiting for it.
fn reports_until(controller: &mut Controller, is_last: impl Fn(&Report) -> bool) -> Vec<Report> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut reports = Vec::new();
    loop {
        reports.extend(controller.reports());
        if reports.iter().any(&is_last) {
            return reports;
        }
        assert!(Instant::now() < deadline, "no such report: {reports:?}");
        thread::sleep(Duration::from_millis(1));
    }
}

fn values_set_together_are_reported(context: &CaseContext<'_>) {
    let [gain, tone] = [spec::id::GAIN, spec::id::TONE].map(id);
    let (mut controller, mut processor) = start(context, 0);
    let is_taken =
        |report: &Report, given| matches!(report, Report::ValuesTaken(mark) if *mark >= given);
    let given = controller
        .set_all(&[(gain, n(0.25)), (tone, n(0.75))])
        .expect("set");
    let early = controller.reports();
    assert!(
        !early.iter().any(|report| is_taken(report, given)),
        "no block has run: {early:?}"
    );
    controller.wait_for_the_controller();
    run(&mut processor);
    let reports = reports_until(&mut controller, |report| is_taken(report, given));
    let taken = reports
        .iter()
        .filter(|report| is_taken(report, given))
        .count();
    assert_eq!(taken, 1, "{reports:?}");
    assert_eq!(pending(&controller), []);
    // Said once.
    run(&mut processor);
    let again = controller.reports();
    assert!(
        !again.iter().any(|report| is_taken(report, given)),
        "{again:?}"
    );
    end(controller, processor);
}

fn a_reading_has_what_was_set(context: &CaseContext<'_>) {
    let gain = id(spec::id::GAIN);
    let (mut controller, processor) = start(context, 0);
    set(&mut controller, spec::id::GAIN, 0.25);
    let first = controller.read_values().expect("asked");
    let asked = controller.read_values().expect("asked");
    assert!(asked > first);
    let is_answer =
        |report: &Report| matches!(report, Report::ValuesRead { at, .. } if *at >= asked);
    let reports = reports_until(&mut controller, is_answer);
    let Some(Report::ValuesRead { values, .. }) = reports.iter().find(|r| is_answer(r)) else {
        unreachable!("it was waited for");
    };
    let values = values.as_ref().expect("read");
    assert!(values.contains(&(gain, n(0.25))), "{values:?}");
    end(controller, processor);
}

fn nothing_is_set_together(context: &CaseContext<'_>) {
    let gain = id(spec::id::GAIN);
    let (mut controller, processor) = start(context, 0);
    let before = value(&mut controller, spec::id::GAIN);
    let error = controller
        .set_all(&[(gain, n(0.25)), (id(spec::id::METER), n(0.5))])
        .expect_err("a meter takes no value");
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert_eq!(pending(&controller), []);
    assert_eq!(value(&mut controller, spec::id::GAIN), before);
    end(controller, processor);
}

/// Neither is read before the deactivation, and both are there after it: in a server in its stream still, in this
/// process beside what the deactivation gives back.
fn reports_outlive_a_deactivation(context: &CaseContext<'_>) {
    let gain = id(spec::id::GAIN);
    let (mut controller, mut processor) = start(context, 0);
    let given = controller.set_all(&[(gain, n(0.25))]).expect("set");
    controller.wait_for_the_controller();
    run(&mut processor);
    let asked = controller.read_values().expect("asked");
    let deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    let reports = deactivated.reports;
    assert!(
        reports
            .iter()
            .any(|report| matches!(report, Report::ValuesTaken(mark) if *mark >= given)),
        "{reports:?}"
    );
    let answer = reports.iter().find_map(|report| match report {
        Report::ValuesRead { at, values } if *at >= asked => Some(values),
        _ => None,
    });
    let Some(Ok(values)) = answer else {
        panic!("no answer to the reading: {reports:?}");
    };
    assert!(values.contains(&(gain, n(0.25))), "{values:?}");
    close(deactivated.plugin);
}

/// An inactive plugin with `Gain` set to 0.25 and no block since.
fn left_pending(context: &CaseContext<'_>) -> Plugin {
    let gain = id(spec::id::GAIN);
    let (mut controller, processor) = start(context, 0);
    refuse_flushes(context.format, &mut controller, 0);
    set(&mut controller, spec::id::GAIN, 0.25);
    let deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    assert_eq!(deactivated.pending, [(gain, n(0.25))]);
    deactivated.plugin
}

/// Activates `plugin`, runs a block and asserts that `Gain` is `expected`, by what the host reads
/// and by what the plugin saves.
fn plays_gain(context: &CaseContext<'_>, plugin: Plugin, expected: f64) {
    let (mut controller, mut processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    controller.wait_for_the_controller();
    run(&mut processor);
    assert_eq!(value(&mut controller, spec::id::GAIN), expected);
    let state = controller.save(StatePurpose::Project).expect("save");
    let saved = transcript::parse(&state.component).expect("the test plugin saves a transcript");
    assert_eq!(saved.values[spec::id::GAIN as usize], expected);
    assert_eq!(state.pending, []);
    end(controller, processor);
}

fn pending_is_given_by_the_next_activation(context: &CaseContext<'_>) {
    let gain = id(spec::id::GAIN);
    let mut plugin = left_pending(context);
    assert_eq!(plugin.value(gain).expect("a value"), n(0.25));
    // Nothing was run in between: it is left pending again.
    let (controller, processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    let deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    assert_eq!(deactivated.pending, [(gain, n(0.25))]);
    plays_gain(context, deactivated.plugin, 0.25);
}

fn a_save_has_what_was_left_pending(context: &CaseContext<'_>) {
    let gain = id(spec::id::GAIN);
    let mut plugin = left_pending(context);
    let state = plugin.save(StatePurpose::Project).expect("save");
    assert_eq!(state.pending, [(gain, n(0.25))]);
    close(plugin);
    let mut other = load(context);
    other
        .restore(&state, StatePurpose::Project)
        .expect("restore");
    assert_eq!(other.value(gain).expect("a value"), n(0.25));
    plays_gain(context, other, 0.25);
}

fn a_restore_replaces_what_was_left_pending(context: &CaseContext<'_>) {
    let gain = id(spec::id::GAIN);
    let mut other = load(context);
    let before = other.save(StatePurpose::Project).expect("save");
    let had = other.value(gain).expect("a value");
    close(other);
    let mut plugin = left_pending(context);
    plugin
        .restore(&before, StatePurpose::Project)
        .expect("restore");
    assert_eq!(plugin.value(gain).expect("a value"), had);
    assert_eq!(
        plugin.save(StatePurpose::Project).expect("save").pending,
        []
    );
    plays_gain(context, plugin, had.get());
}

/// The controller refuses `Gain`: in the end neither it nor the processor has the value, nothing waits, and the
/// values set beside it are set.
fn a_refused_value_is_given_to_nobody(context: &CaseContext<'_>) {
    let [gain, tone] = [spec::id::GAIN, spec::id::TONE].map(id);
    let (mut controller, mut processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::REFUSE_GAIN_SET, None);
    run(&mut processor);
    let _ = controller.reports();
    let before = value(&mut controller, spec::id::GAIN);
    let is_refusal = |report: &Report| *report == Report::Notice(Notice::SetRefused { id: gain });

    if let Err(error) = controller.set(gain, n(0.75)) {
        assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    } else {
        reports_until(&mut controller, is_refusal);
    }
    run(&mut processor);
    let given = controller
        .set_all(&[(gain, n(0.875)), (tone, n(0.25))])
        .expect("set");
    let is_taken = |report: &Report| matches!(report, Report::ValuesTaken(mark) if *mark >= given);
    let mut reports = reports_until(&mut controller, is_refusal);
    run(&mut processor);
    run(&mut processor);
    if !reports.iter().any(is_taken) {
        reports.extend(reports_until(&mut controller, is_taken));
    }

    assert_eq!(value(&mut controller, spec::id::GAIN), before);
    assert_eq!(value(&mut controller, spec::id::TONE), 0.25);
    assert_eq!(pending(&controller), []);
    let state = controller.save(StatePurpose::Project).expect("save");
    let saved = transcript::parse(&state.component).expect("the test plugin saves a transcript");
    let saved = saved.values;
    assert_eq!(saved[spec::id::GAIN as usize], before, "{state:?}");
    assert_eq!(saved[spec::id::TONE as usize], 0.25, "{state:?}");
    end(controller, processor);
}

/// Sets that the controller has not answered yet when the app saves or deactivates: the refused one is
/// in neither, and the one the controller took before it stands.
fn a_refused_value_is_in_no_list(context: &CaseContext<'_>) {
    let gain = id(spec::id::GAIN);
    let (mut controller, mut processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::REFUSE_GAIN_SET, None);
    run(&mut processor);
    let set_back_to_back = |controller: &mut Controller| {
        for value in [0.25, 0.375, 0.75] {
            // In this process the refusal is the call's answer.
            if let Err(error) = controller.set(gain, n(value)) {
                assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
            }
        }
    };

    set_back_to_back(&mut controller);
    let state = controller.save(StatePurpose::Project).expect("save");
    let saved = transcript::parse(&state.component).expect("the test plugin saves a transcript");
    let waiting = state.pending.iter().find(|&&(id, _)| id == gain);
    let restored = waiting.map_or(saved.values[spec::id::GAIN as usize], |&(_, v)| v.get());
    assert_eq!(restored, 0.375, "{state:?}");

    set_back_to_back(&mut controller);
    let deactivated = controller.deactivate(processor).expect("a deactivation");
    // VST 3 gives the plugin the value in a flush before it is deactivated.
    let mut plugin = deactivated.plugin;
    let waiting = deactivated.pending.iter().find(|&&(id, _)| id == gain);
    if context.format == Format::Vst3 {
        assert_eq!(waiting, None);
        assert_eq!(last_given(&mut plugin, spec::id::GAIN), Some(0.375));
    } else {
        assert_eq!(
            waiting,
            Some(&(gain, n(0.375))),
            "{:?}",
            deactivated.pending
        );
    }
    plugin.close().expect("a close");
}

/// `Mode` is declared badly, which only its range or its steps say: its id is known and it is not read-only.
fn nothing_is_set_with_a_bad_parameter(context: &CaseContext<'_>) {
    let [gain, mode] = [spec::id::GAIN, spec::id::MODE].map(id);
    let (mut controller, processor) = start(context, spec::script::MALFORMED_PARAM);
    let before = value(&mut controller, spec::id::GAIN);
    let error = controller
        .set_all(&[(gain, n(0.25)), (mode, n(0.5))])
        .expect_err("a parameter declared badly takes no value");
    assert_eq!(error.kind(), ErrorKind::Malformed, "{error}");
    assert_eq!(pending(&controller), []);
    assert_eq!(value(&mut controller, spec::id::GAIN), before);
    end(controller, processor);
}

/// What the plugin's user changed comes before the answer to a reading asked after it, and the
/// answer has it. A notice given as a report is not given by a take again.
fn an_edit_comes_before_the_reading(context: &CaseContext<'_>) {
    let gain = id(spec::id::GAIN);
    let (mut controller, processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::EDIT_AT_TRACK, None);
    let _ = controller.reports();
    controller
        .set_track(&TrackInfo::default())
        .expect("a track");
    let asked = controller.read_values().expect("asked");
    let is_edit = |report: &Report| {
        matches!(
            report,
            Report::Notice(Notice::Edit { id, kind: EditKind::Value(to) })
                if *id == gain && *to == n(0.125)
        )
    };
    let is_answer =
        |report: &Report| matches!(report, Report::ValuesRead { at, .. } if *at >= asked);
    let reports = reports_until(&mut controller, is_answer);
    let edit = reports.iter().position(is_edit);
    let answer = reports.iter().position(is_answer);
    assert!(edit.is_some() && edit < answer, "{reports:?}");
    let Some(Report::ValuesRead { values, .. }) = reports.iter().find(|r| is_answer(r)) else {
        unreachable!("it was waited for");
    };
    assert!(values.as_ref().expect("read").contains(&(gain, n(0.125))));
    let again = controller.take_notices();
    assert!(
        !again
            .iter()
            .any(|notice| matches!(notice, Notice::Edit { .. })),
        "{again:?}"
    );
    end(controller, processor);
}

/// The plugin's user turns a knob, and again after a reactivation before any block has run: the next block takes
/// it, and nothing is left pending.
fn a_knob_right_after_a_reactivation(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::EDIT_AT_TRACK, None);
    let turn = |controller: &mut Controller| {
        controller
            .set_track(&TrackInfo::default())
            .expect("a track");
        thread::sleep(Duration::from_millis(50));
        let _ = controller.reports();
    };
    turn(&mut controller);
    run(&mut processor);
    let plugin = deactivate(controller, processor);
    let (mut controller, mut processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate again: {e:?}"));
    turn(&mut controller);
    run(&mut processor);
    run(&mut processor);
    let _ = controller.reports();
    assert_eq!(pending(&controller), []);
    end(controller, processor);
}

/// The plugin's user turns a knob after a restore: it stands over the value that came with the state.
fn a_knob_turned_after_a_restore(context: &CaseContext<'_>) {
    let gain = id(spec::id::GAIN);
    let (mut controller, mut processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::EDIT_AT_TRACK, None);
    let mut state = controller.save(StatePurpose::Project).expect("a state");
    state.pending = vec![(gain, n(0.5))];
    let refused = controller
        .restore(&state, StatePurpose::Project)
        .expect("restored");
    assert_eq!(refused.len(), 0);
    // The test plugin turns its knob to 0.125 when it is told the track.
    controller
        .set_track(&TrackInfo::default())
        .expect("a track");
    run(&mut processor);
    assert_eq!(controller.value(gain).expect("a value"), n(0.125));
    end(controller, processor);
}

/// One block; the first output channel.
fn run(processor: &mut Processor<f32>) -> Vec<f32> {
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(processor, FRAMES, None, &inputs, &mut outputs).expect("a block");
    outputs[0].plane(0).to_vec()
}

/// What the processor's side of the plugin recorded.
fn processor_records(controller: &mut Controller, kind: Kind) -> Vec<(u32, f64)> {
    records(&controller_transcripts(controller)[0], kind)
}

fn set(controller: &mut Controller, param: u32, value: f64) {
    controller
        .set(id(param), n(value))
        .unwrap_or_else(|e| panic!("set {param} {value}: {e}"));
}

fn value(controller: &mut Controller, param: u32) -> f64 {
    controller
        .value(id(param))
        .unwrap_or_else(|e| panic!("value {param}: {e}"))
        .get()
}

fn pending(controller: &Controller) -> Vec<(u32, f64)> {
    controller
        .pending()
        .into_iter()
        .map(|(id, value)| (id.get(), value.get()))
        .collect()
}

#[track_caller]
fn assert_near(found: f64, expected: f64) {
    assert!(
        (found - expected).abs() < 1e-9,
        "found {found}, expected {expected}"
    );
}

/// Sets `value` of parameter `param` so that it goes to the plugin with the next block: on the controller, or on the
/// processor where the controller's own is [set at the call](CaseContext::sets_at_the_call).
fn give(
    context: &CaseContext<'_>,
    controller: &mut Controller,
    processor: &mut Processor<f32>,
    param: u32,
    value: f64,
) {
    if context.sets_at_the_call() {
        let change = ParamChange {
            id: id(param),
            value: n(value),
        };
        assert_no_alloc::assert_no_alloc(|| processor.set_value(change)).expect("a value");
    } else {
        set(controller, param, value);
    }
}

/// An Audio Unit has the value when the call returns: it reads it, and no block brings it. The processor asks for a
/// block all the same, which renders with it.
fn set_at_the_call(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::LEVEL);
    set(&mut controller, spec::id::GAIN, 0.25);
    assert_near(value(&mut controller, spec::id::GAIN), 0.25);
    assert_eq!(pending(&controller), []);
    assert!(processor.has_pending_values());
    assert_eq!(run(&mut processor), vec![-9.0; FRAMES]);
    assert!(!processor.has_pending_values());
    assert_eq!(processor_records(&mut controller, Kind::ParamIn), []);
    end(controller, processor);
}

/// A value set before any block is given to the processor in the first one, at offset 0 and as the format speaks it
/// (CLAP plain -9 dB with the cookie the plugin gave; VST 3 the point 0.25), and the block renders with it from its
/// first sample. A VST 3 controller is told at the call, apart from the processor.
fn a_value_reaches_the_plugin(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::LEVEL);
    give(
        context,
        &mut controller,
        &mut processor,
        spec::id::GAIN,
        0.25,
    );
    assert_eq!(
        processor_records(&mut controller, Kind::ParamIn),
        [],
        "nothing before a block"
    );
    let out = run(&mut processor);
    assert_eq!(out, vec![-9.0; FRAMES], "from the block's first sample");
    let sent = spec::sent(context.format, spec::id::GAIN, 0.25);
    assert_eq!(
        processor_records(&mut controller, Kind::ParamIn),
        [(spec::id::GAIN, sent)]
    );
    assert_eq!(
        processor_records(&mut controller, Kind::ParamAt),
        [(spec::id::GAIN, 0.0)]
    );
    let transcripts = controller_transcripts(&mut controller);
    match context.format {
        Format::Clap => assert_eq!(
            records(&transcripts[0], Kind::ParamCookie),
            [(spec::id::GAIN, 1.0)]
        ),
        Format::Vst3 => {
            // Told at the call; a server has also taken since the block, which tells what the block was given.
            let times = match context.hosting {
                Hosting::InProcess => 1,
                Hosting::Server(_) => 2,
            };
            assert_eq!(
                records(&transcripts[1], Kind::ControllerSet),
                vec![(spec::id::GAIN, 0.25); times]
            );
            assert_eq!(records(&transcripts[1], Kind::BeginEdit), [], "automatable");
        }
        Format::Au => {}
    }
    run(&mut processor);
    assert_eq!(
        processor_records(&mut controller, Kind::ParamIn).len(),
        1,
        "sent once"
    );
    end(controller, processor);
}

/// `value` is the value set while the plugin has not taken it, and the plugin's own after: a stepped parameter set
/// to 0.4 reads 0.4, then the step the plugin took, 1 of 3.
fn a_value_is_pending_until_delivered(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    run(&mut processor);
    assert!(!processor.has_pending_values());
    set(&mut controller, spec::id::MODE, 0.4);
    assert_near(value(&mut controller, spec::id::MODE), 0.4);
    assert_eq!(pending(&controller), [(spec::id::MODE, 0.4)]);
    assert!(processor.has_pending_values());
    controller.wait_for_the_controller();
    run(&mut processor);
    assert!(!processor.has_pending_values());
    assert_eq!(pending(&controller), []);
    assert_near(value(&mut controller, spec::id::MODE), 1.0 / 3.0);
    assert_eq!(controller.counts().values_clamped, 0);
    end(controller, processor);
}

/// CLAP is sent a step, to the nearest with halves away from zero (0.4 of three is step 1, 0.5 is step 2); VST 3 the
/// value as set.
fn a_stepped_value(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    for value in [0.4, 0.5] {
        give(
            context,
            &mut controller,
            &mut processor,
            spec::id::MODE,
            value,
        );
        controller.wait_for_the_controller();
        run(&mut processor);
    }
    let sent = |value| {
        (
            spec::id::MODE,
            spec::sent(context.format, spec::id::MODE, value),
        )
    };
    assert_eq!(
        processor_records(&mut controller, Kind::ParamIn),
        [sent(0.4), sent(0.5)]
    );
    end(controller, processor);
}

fn only_the_latest_is_sent(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    give(
        context,
        &mut controller,
        &mut processor,
        spec::id::GAIN,
        0.75,
    );
    give(
        context,
        &mut controller,
        &mut processor,
        spec::id::GAIN,
        0.25,
    );
    controller.wait_for_the_controller();
    run(&mut processor);
    assert_eq!(
        processor_records(&mut controller, Kind::ParamIn),
        [(
            spec::id::GAIN,
            spec::sent(context.format, spec::id::GAIN, 0.25)
        )]
    );
    end(controller, processor);
}

/// Of a value set on the controller and then one given to the processor, both before a block, the plugin is given the
/// processor's.
fn an_offline_block_after_a_restore(context: &CaseContext<'_>) {
    let (mut controller, mut processor) =
        start_with(context, 0, |setup| setup.mode = ProcessMode::Offline);
    set(&mut controller, spec::id::TONE, 0.25);
    let state = controller.save(StatePurpose::Project).expect("a state");
    controller
        .restore(&state, StatePurpose::Project)
        .expect("a restore");

    // A block that waits for a value that will not come gives up only after seconds.
    let start = Instant::now();
    run(&mut processor);
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    assert_near(value(&mut controller, spec::id::TONE), 0.25);
    end(controller, processor);
}

fn the_processors_value_is_newer(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = spec::id::GAIN;
    set(&mut controller, gain, 0.75);
    let change = ParamChange {
        id: id(gain),
        value: n(0.25),
    };
    assert_no_alloc::assert_no_alloc(|| processor.set_value(change)).expect("a value");
    run(&mut processor);
    assert_eq!(
        processor_records(&mut controller, Kind::ParamIn),
        [(gain, spec::sent(context.format, gain, 0.25))]
    );
    end(controller, processor);
}

/// Sets `value` of Gain on the processor, which allocates nothing.
fn set_on_the_processor(processor: &mut Processor<f32>, value: f64) {
    let change = ParamChange {
        id: id(spec::id::GAIN),
        value: n(value),
    };
    assert_no_alloc::assert_no_alloc(|| processor.set_value(change)).expect("a value");
}

/// A value set on the processor that no block has given comes back with the controller's, and a state that loads
/// replaces it.
fn the_processors_value_comes_back(context: &CaseContext<'_>) {
    let gain = spec::id::GAIN;
    let (mut controller, mut processor) = start(context, 0);
    refuse_flushes(context.format, &mut controller, 0);
    let state = controller.save(StatePurpose::Project).expect("a state");
    set_on_the_processor(&mut processor, 0.25);
    controller
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    set(&mut controller, spec::id::TONE, 0.5);
    set(&mut controller, gain, 0.75);
    set_on_the_processor(&mut processor, 0.875);
    let deactivated = controller.deactivate(processor).expect("a deactivation");
    let mut waiting = vec![(id(gain), n(0.875))];
    if context.format != Format::Au {
        waiting.push((id(spec::id::TONE), n(0.5)));
    }
    waiting.sort_by_key(|&(id, _)| id);
    assert_eq!(deactivated.pending, waiting);
    deactivated.plugin.close().expect("a close");

    let (mut controller, mut processor) = start(context, 0);
    // A value that the restore left would come back as pending.
    refuse_flushes(context.format, &mut controller, 0);
    set_on_the_processor(&mut processor, 0.25);
    controller
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    let deactivated = controller.deactivate(processor).expect("a deactivation");
    assert_eq!(deactivated.pending, []);
    deactivated.plugin.close().expect("a close");
}

/// Neither a state nor a preset that fails to load takes a value from the processor.
fn a_failed_load_keeps_the_processors_value(context: &CaseContext<'_>) {
    let gain = spec::id::GAIN;
    let (mut controller, mut processor) = start(context, 0);
    let state = controller.save(StatePurpose::Project).expect("a state");
    trigger_controller(&mut controller, 0, spec::trigger::REFUSE_LOAD, None);
    run(&mut processor);
    let before = processor_records(&mut controller, Kind::ParamIn).len();

    set_on_the_processor(&mut processor, 0.25);
    let mut unloadable = state.clone();
    if context.format == Format::Au {
        // Apple's interface has no refusal of a load: a property list cut short is what fails.
        unloadable.component.pop();
    }
    controller
        .restore(&unloadable, StatePurpose::Project)
        .expect_err("a refused load");
    run(&mut processor);
    assert_eq!(
        processor_records(&mut controller, Kind::ParamIn)[before..],
        [(gain, spec::sent(context.format, gain, 0.25))]
    );

    set_on_the_processor(&mut processor, 0.75);
    controller
        .load_preset(PresetLocation::Plugin, Some(spec::preset::REFUSED))
        .expect_err("a refused preset");
    run(&mut processor);
    assert_eq!(
        processor_records(&mut controller, Kind::ParamIn)[before + 1..],
        [(gain, spec::sent(context.format, gain, 0.75))]
    );
    end(controller, processor);
}

/// The VST 3 controller and the Audio Unit have the value told, and no format's processor is given it or owed it; a CLAP
/// plugin is left as it was. A value set after goes as any other.
fn telling_the_edit_controller(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = spec::id::GAIN;
    controller
        .set_controller_value(id(gain), n(0.875))
        .expect("a value");
    let told = match context.format {
        Format::Clap => 0.5,
        Format::Au => 0.875,
        Format::Vst3 => {
            assert_eq!(
                records(
                    &controller_transcripts(&mut controller)[1],
                    Kind::ControllerSet
                ),
                [(gain, 0.875)]
            );
            0.875
        }
    };
    assert_near(value(&mut controller, gain), told);
    assert_eq!(pending(&controller), []);
    run(&mut processor);
    let _ = controller.take_notices();
    run(&mut processor);
    assert_eq!(processor_records(&mut controller, Kind::ParamIn), []);
    give(context, &mut controller, &mut processor, gain, 0.25);
    run(&mut processor);
    assert_eq!(
        processor_records(&mut controller, Kind::ParamIn),
        [(gain, spec::sent(context.format, gain, 0.25))]
    );
    assert_near(value(&mut controller, gain), 0.25);
    let error = controller
        .set_controller_value(id(u32::MAX), n(0.0))
        .expect_err("no such parameter");
    assert_eq!(error.kind(), ErrorKind::NotFound);
    end(controller, processor);
}

/// A value given to the processor before the controller is told another goes with the next block all the same.
fn telling_leaves_what_waits(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = spec::id::GAIN;
    set_on_the_processor(&mut processor, 0.25);
    controller
        .set_controller_value(id(gain), n(0.875))
        .expect("a value");
    assert!(processor.has_pending_values());
    run(&mut processor);
    assert_eq!(
        processor_records(&mut controller, Kind::ParamIn),
        [(gain, spec::sent(context.format, gain, 0.25))]
    );
    end(controller, processor);
}

/// Every parameter is listed once, the read-only one as refused, and the processor refuses a change of it alike.
fn what_takes_no_value_is_listed(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, 0);
    let listed: Vec<_> = controller
        .check_writable()
        .into_iter()
        .map(|(id, writable)| (id.get(), writable.map_err(|error| error.kind())))
        .collect();
    let mut expected: Vec<_> = spec::PARAMS
        .iter()
        .map(|param| {
            // VST 3's hidden parameters are read-only too.
            let refused = spec::flags(context.format, param).contains(ParamFlags::READ_ONLY);
            let writable = if refused {
                Err(ErrorKind::Refused)
            } else {
                Ok(())
            };
            (param.id, writable)
        })
        .collect();
    // The host lists them in the order of its own ids.
    let ids = crate::ids::Ids::of(context.format);
    expected.sort_by_key(|&(number, _)| ids.host_id(id(number)));
    assert_eq!(listed, expected);
    let accepts = processor.accepts();
    let called = |number| crate::ids::Ids::of(context.format).host_id(id(number));
    assert_eq!(
        accepts.check_change(called(spec::id::METER)),
        Err(PushErrorKind::ReadOnly)
    );
    assert!(accepts.check_change(called(spec::id::GAIN)).is_ok());
    end(controller, processor);
}

/// An unknown id and a read-only parameter fail at the call, naming the id, and neither half of the plugin hears of
/// them. Every call that takes an id refuses an unknown one.
fn refused_at_the_call(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    for (param, kind) in [
        (99, ErrorKind::NotFound),
        (spec::id::METER, ErrorKind::Refused),
    ] {
        let error = controller.set(id(param), n(0.5)).expect_err("not settable");
        assert_eq!(error.kind(), kind, "{error}");
        assert!(
            error.reason().starts_with("set: ") && error.reason().contains(&param.to_string()),
            "{error}"
        );
    }
    let kinds = [
        controller.value(id(99)).map(drop),
        controller.to_plain(id(99), n(0.5)).map(drop),
        controller.to_normalized(id(99), 0.5).map(drop),
        controller.value_to_text(id(99), n(0.5)).map(drop),
        controller.text_to_value(id(99), "0.5").map(drop),
    ]
    .map(|result| result.expect_err("no such parameter").kind());
    assert_eq!(kinds, [ErrorKind::NotFound; 5]);
    assert_eq!(pending(&controller), []);
    run(&mut processor);
    for transcript in controller_transcripts(&mut controller) {
        assert_eq!(records(&transcript, Kind::ParamIn), []);
        assert_eq!(records(&transcript, Kind::ControllerSet), []);
    }
    end(controller, processor);
}

/// With room for two parameter changes a block, the third value waits for the next, and everything is pending until
/// it has gone.
fn values_past_capacity_follow(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.param_changes = NonZeroU32::new(2).expect("two");
    });
    let mut values = [
        (spec::id::GAIN, 0.25),
        (spec::id::MODE, 1.0),
        (spec::id::TONE, 0.5),
    ];
    // They go in the order of the host's own ids.
    let ids = crate::ids::Ids::of(context.format);
    values.sort_by_key(|&(param, _)| ids.host_id(id(param)));
    for (param, value) in values {
        give(context, &mut controller, &mut processor, param, value);
    }
    // A value given to the processor is no value of the controller's.
    let pending_of = |values: &[(u32, f64)]| match context.sets_at_the_call() {
        true => Vec::new(),
        false => values.to_vec(),
    };
    let [first, second, third] = values.map(|(param, _)| param);
    let sent = |controller: &mut Controller| {
        processor_records(controller, Kind::ParamIn)
            .iter()
            .map(|&(id, _)| id)
            .collect::<Vec<_>>()
    };
    controller.wait_for_the_controller();
    run(&mut processor);
    assert_eq!(sent(&mut controller), [first, second]);
    // What the block gave the plugin is pending no more, and what had no room still is.
    assert_eq!(pending(&controller), pending_of(&values[2..]));
    assert!(processor.has_pending_values());
    run(&mut processor);
    assert!(!processor.has_pending_values());
    assert_eq!(sent(&mut controller), [first, second, third]);
    assert_eq!(pending(&controller), []);
    end(controller, processor);
}

/// A block the plugin answers with an error leaves its values pending, and the next block sends them again.
fn a_failed_block_keeps_its_values(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::REFUSE_PROCESS);
    give(
        context,
        &mut controller,
        &mut processor,
        spec::id::GAIN,
        0.25,
    );
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(&mut processor, FRAMES, None, &inputs, &mut outputs).expect_err("a failing block");
    let waiting = match context.sets_at_the_call() {
        true => vec![],
        false => vec![(spec::id::GAIN, 0.25)],
    };
    assert_eq!(pending(&controller), waiting);
    assert!(processor.has_pending_values());
    configure_controller(&mut controller, 0);
    run(&mut processor);
    assert_eq!(pending(&controller), []);
    let sent = spec::sent(context.format, spec::id::GAIN, 0.25);
    assert_eq!(
        processor_records(&mut controller, Kind::ParamIn),
        [(spec::id::GAIN, sent); 2]
    );
    end(controller, processor);
}

/// A value the plugin reports past the range is brought to the nearer end, NaN to 0, and counted.
fn a_value_outside_the_range(context: &CaseContext<'_>) {
    for (word, clamped) in [
        (spec::script::HIGH_VALUE, 1.0),
        (spec::script::NAN_VALUE, 0.0),
    ] {
        let (mut controller, processor) = start(context, word);
        assert_near(value(&mut controller, spec::id::GAIN), clamped);
        assert_eq!(controller.counts().values_clamped, 1);
        end(controller, processor);
    }
}

/// `Gain` is -12..=0 dB, `Mode` 0..=3 stepped and `Tone` the log map `20000 * 1000^(-n)`: CLAP declares `Tone` as the
/// plain range 20..=20000, so its conversions there are the linear range's, and VST 3 answers the map.
/// The conversions and the text of `$c`, a plugin that is active or not, against the test plugin's figures.
macro_rules! assert_converts {
    ($c:expr, $format:expr) => {{
        let value = $c.value(id(spec::id::GAIN)).expect("a value");
        assert_near(value.get(), 0.5);
        let error = $c.value(id(u32::MAX)).expect_err("no such parameter");
        assert_eq!(error.kind(), ErrorKind::NotFound, "{error}");
        let gain = id(spec::id::GAIN);
        assert_near($c.to_plain(gain, n(0.25)).expect("plain"), -9.0);
        assert_near(
            $c.to_normalized(gain, -9.0).expect("normalized").get(),
            0.25,
        );
        assert_near(
            $c.to_normalized(id(spec::id::MODE), 1.6)
                .expect("a step")
                .get(),
            2.0 / 3.0,
        );
        let (middle, low) = match $format {
            // Both declare the plain range 20..=20000.
            Format::Clap | Format::Au => (10_010.0, 0.0),
            // sqrt(20 * 20000)
            Format::Vst3 => (400_000.0_f64.sqrt(), 1.0),
        };
        let tone = id(spec::id::TONE);
        assert_near($c.to_plain(tone, n(0.5)).expect("plain"), middle);
        assert_near($c.to_normalized(tone, 20.0).expect("normalized").get(), low);
        assert_eq!($c.value_to_text(gain, n(0.25)).expect("text"), "-9.000");
        assert_near($c.text_to_value(gain, "-3").expect("a value").get(), 0.75);
        let error = $c.text_to_value(gain, "-3\0").expect_err("a NUL");
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        let error = $c.text_to_value(gain, "loud").expect_err("no number");
        // An Audio Unit answers every text with a number, so what it cannot read is one outside the range.
        let unread = match $format {
            Format::Clap | Format::Vst3 => ErrorKind::Refused,
            Format::Au => ErrorKind::Malformed,
        };
        assert_eq!(error.kind(), unread, "{error}");
        match $format {
            Format::Clap | Format::Au => {
                let error = $c.to_normalized(gain, 5.0).expect_err("past the range");
                assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
            }
            // The test plugin's controller clamps; the answer is its own.
            Format::Vst3 => assert_near($c.to_normalized(gain, 5.0).expect("clamped").get(), 1.0),
        }
    }};
}

/// The same answers before the plugin is activated and after.
fn conversions(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    assert_converts!(plugin, context.format);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    assert_converts!(controller, context.format);
    end(controller, processor);
}

fn wild_answers(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, spec::script::WILD_TONE);
    let tone = id(spec::id::TONE);
    let error = controller
        .text_to_value(tone, "100")
        .expect_err("past the range");
    assert_eq!(error.kind(), ErrorKind::Malformed, "{error}");
    match context.format {
        // CLAP's and an Audio Unit's plain values are the range's, so the plugin is not asked.
        Format::Clap | Format::Au => {
            assert_near(controller.to_plain(tone, n(0.5)).expect("plain"), 10_010.0)
        }
        Format::Vst3 => {
            let error = controller
                .to_plain(tone, n(0.5))
                .expect_err("past the range");
            assert_eq!(error.kind(), ErrorKind::Malformed, "{error}");
        }
    }
    end(controller, processor);
}

fn lists_its_parameters(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let listed = |answer: Result<Vec<Result<tutti_plugin_types::ParamInfo, _>>, _>| {
        let answer: Result<_, tutti_plugin_types::Error> = answer;
        answer
            .expect("a list")
            .into_iter()
            .map(|item: Result<_, tutti_plugin_types::Error>| item.expect("readable"))
            .collect::<Vec<_>>()
    };
    let inactive = listed(plugin.params());
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    assert_eq!(listed(controller.params()), inactive);
    assert_eq!(inactive.len(), spec::PARAMS.len());
    end(controller, processor);
}

/// As [`a_range_of_one_value`], for a unit, which says what it made of the value once it has it.
fn a_units_range_of_one(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::FLAT_HIDDEN);
    set(&mut controller, spec::id::HIDDEN, 0.7);
    let plain = controller.to_plain(id(spec::id::HIDDEN), n(0.9));
    assert_near(plain.expect("plain"), 0.5);
    if !context.sets_at_the_call() {
        run(&mut processor);
    }
    assert_near(value(&mut controller, spec::id::HIDDEN), 0.0);
    end(controller, processor);
}

fn a_range_of_one_value(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::FLAT_HIDDEN);
    set(&mut controller, spec::id::HIDDEN, 0.7);
    assert_near(
        controller
            .to_plain(id(spec::id::HIDDEN), n(0.9))
            .expect("plain"),
        0.5,
    );
    run(&mut processor);
    assert_eq!(
        processor_records(&mut controller, Kind::ParamIn),
        [(spec::id::HIDDEN, 0.5)]
    );
    assert_near(value(&mut controller, spec::id::HIDDEN), 0.0);
    end(controller, processor);
}

/// `Hidden` is one the unit takes on its main thread alone (`kAudioUnitParameterFlag_NonRealTime`).
fn set_outside_the_audio(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    set(&mut controller, spec::id::HIDDEN, 0.25);
    run(&mut processor);
    assert_eq!(pending(&controller), []);
    assert_near(value(&mut controller, spec::id::HIDDEN), 0.25);
    assert_eq!(processor.counts().input_params_lost, Losses::ZERO);
    end(controller, processor);
}

/// `kIsHidden` implies `kIsReadOnly`; the test plugin declares `Hidden` with the first alone.
fn a_hidden_parameter_is_read_only(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, 0);
    let error = controller
        .set(id(spec::id::HIDDEN), n(0.5))
        .expect_err("not settable");
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    let transcripts = controller_transcripts(&mut controller);
    assert_eq!(records(&transcripts[1], Kind::ControllerSet), []);
    end(controller, processor);
}

/// The header brackets a host's change to a parameter that is neither automatable, read-only nor hidden.
fn a_manual_parameter_is_bracketed(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, spec::script::MANUAL_GAIN);
    set(&mut controller, spec::id::GAIN, 0.25);
    let edits: Vec<Kind> = controller_transcripts(&mut controller)[1]
        .records
        .iter()
        .map(|r| r.kind)
        .filter(|k| matches!(k, Kind::BeginEdit | Kind::ControllerSet | Kind::EndEdit))
        .collect();
    assert_eq!(edits, [Kind::BeginEdit, Kind::ControllerSet, Kind::EndEdit]);
    end(controller, processor);
}
