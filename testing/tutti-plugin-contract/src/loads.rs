//! The cases of the order of values: which of a `set`, a pushed change, a knob and a load the
//! plugin, its edit controller and `pending` end with. Each catches the plugin inside a call with a
//! gate of the test plugin (`core/gate.rs`), or gives a block no room.

use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};
use tutti_units::Losses;

use tutti_plugin_types::{
    EditKind, Notice, ParamId, PresetLocation, State, StatePurpose, TrackInfo,
};

use crate::Format;
use crate::cases::{Case, CaseContext, controller_transcripts, scripted, trigger_blob};
use crate::events::{count, push_value, start_with};
use crate::hosting::{Controller, Processor};
use crate::process::end;
use crate::spec::{id, preset, trigger};
use tutti_shared_plugin::transcript::{Kind, Saved};
use tutti_units::Normalized;

const LIMIT: Duration = Duration::from_secs(30);
/// How long a gate stays shut once the plugin is at it: enough for a call that does not wait for
/// the plugin to return.
const SHUT: Duration = Duration::from_millis(300);

/// The cases of both hostings. An Audio Unit has no gates, and takes its values at the call.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    if format == Format::Au {
        return Vec::new();
    }
    let mut list: Vec<(&'static str, Case)> = vec![
        (
            "a_load_stands_over_a_value_a_running_block_has",
            over_a_set_value,
        ),
        (
            "a_load_stands_over_the_pending_value_of_the_one_before",
            over_the_load_before,
        ),
        ("a_load_stands_over_a_push_a_running_block_has", over_a_push),
        (
            "a_load_stands_over_a_push_of_a_block_not_yet_begun",
            over_a_push_not_begun,
        ),
        (
            "a_push_takes_away_the_value_that_waits_for_room",
            a_push_takes_the_waiting_value,
        ),
        (
            "a_value_a_push_replaced_is_not_pending",
            a_replaced_value_is_not_pending,
        ),
    ];
    if format == Format::Vst3 {
        list.push(("a_block_gets_all_of_a_loads_values_or_none", all_or_none));
        list.push((
            "what_the_plugin_reports_in_a_load_is_not_told_over_its_value",
            reported_in_a_load,
        ));
    }
    list
}

/// The cases that need a call on its way while another is made: only a server has one.
pub(crate) fn server_only_cases(format: Format) -> Vec<(&'static str, Case)> {
    if format == Format::Clap {
        return vec![(
            "a_save_asked_before_a_preset_has_the_value_or_the_preset",
            save_before_a_preset,
        )];
    }
    if format != Format::Vst3 {
        return Vec::new();
    }
    vec![
        ("a_set_made_after_a_knob_stands_over_it", set_after_the_knob),
        (
            "a_block_told_before_a_set_leaves_the_controller_with_the_processor",
            block_before_a_set,
        ),
    ]
}

/// A gate of the test plugin, made before the activation.
struct Gate {
    shut: PathBuf,
    waiting: PathBuf,
}

impl Gate {
    fn new(context: &CaseContext<'_>, name: &str) -> Gate {
        let library = context.plugin_files.library(context.format);
        let beside = |suffix: String| {
            let mut path = library.clone().into_os_string();
            path.push(suffix);
            PathBuf::from(path)
        };
        fs::write(beside(".gates".into()), []).expect("the plugin looks for gates");
        Gate {
            shut: beside(format!(".{name}-gate")),
            waiting: beside(format!(".{name}-waiting")),
        }
    }

    fn shut(&self) {
        fs::write(&self.shut, []).expect("a gate");
    }

    fn await_the_plugin(&self) {
        let start = Instant::now();
        while !self.waiting.exists() {
            assert!(start.elapsed() < LIMIT, "the plugin never came to the gate");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn open(&self) {
        fs::remove_file(&self.shut).expect("the gate");
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.shut);
    }
}

fn start(context: &CaseContext<'_>, room: Option<u32>) -> (Controller, Processor<f32>) {
    start_with(context, 0, |setup| {
        if let Some(room) = room {
            setup.capacity.param_changes = count(room);
        }
    })
}

fn n(value: f64) -> Normalized {
    Normalized::new(value).expect("in range")
}

fn set(controller: &mut Controller, param: u32, value: f64) {
    controller
        .set(ParamId::new(param), n(value))
        .expect("a value");
}

fn run(processor: &mut Processor<f32>) {
    crate::events::run(processor);
}

fn saved(controller: &mut Controller) -> Saved {
    controller_transcripts(controller).swap_remove(0)
}

/// What the plugin's processor and its controller have of `param`.
fn has(controller: &mut Controller, param: u32) -> (f64, f64) {
    let processor = saved(controller).values[param as usize];
    let value = controller
        .value(ParamId::new(param))
        .expect("a value")
        .get();
    (processor, value)
}

/// A state the plugin saves with `param` at `value`.
fn state_with(
    controller: &mut Controller,
    processor: &mut Processor<f32>,
    param: u32,
    value: f64,
) -> State {
    set(controller, param, value);
    run(processor);
    controller.save(StatePurpose::Project).expect("a save")
}

/// Restores `state` while a block is inside the plugin, which took its values before.
fn restore_while_a_block_runs(
    gate: &Gate,
    controller: &mut Controller,
    processor: &mut Processor<f32>,
    state: &State,
) {
    gate.shut();
    thread::scope(|scope| {
        scope.spawn(|| run(processor));
        gate.await_the_plugin();
        scope.spawn(|| {
            thread::sleep(SHUT);
            gate.open();
        });
        controller
            .restore(state, StatePurpose::Project)
            .expect("a restore");
    });
}

fn over_a_set_value(context: &CaseContext<'_>) {
    let gate = Gate::new(context, "block");
    let (mut controller, mut processor) = start(context, None);
    let state = state_with(&mut controller, &mut processor, id::GAIN, 0.75);
    set(&mut controller, id::GAIN, 0.25);
    restore_while_a_block_runs(&gate, &mut controller, &mut processor, &state);
    run(&mut processor);
    assert_eq!(
        has(&mut controller, id::GAIN),
        (0.75, 0.75),
        "the processor's and the controller's"
    );
    end(controller, processor);
}

fn over_the_load_before(context: &CaseContext<'_>) {
    let gate = Gate::new(context, "block");
    let (mut controller, mut processor) = start(context, None);
    let second = state_with(&mut controller, &mut processor, id::GAIN, 0.25);
    let mut first = second.clone();
    first.pending = vec![(ParamId::new(id::GAIN), n(0.5))];
    controller
        .restore(&first, StatePurpose::Project)
        .expect("a restore");
    restore_while_a_block_runs(&gate, &mut controller, &mut processor, &second);
    run(&mut processor);
    assert_eq!(
        has(&mut controller, id::GAIN),
        (0.25, 0.25),
        "the processor's and the controller's"
    );
    end(controller, processor);
}

fn over_a_push(context: &CaseContext<'_>) {
    let gate = Gate::new(context, "block");
    let (mut controller, mut processor) = start(context, None);
    let state = state_with(&mut controller, &mut processor, id::GAIN, 0.75);
    push_value(&mut processor, 0, id::GAIN, 0.25);
    restore_while_a_block_runs(&gate, &mut controller, &mut processor, &state);
    run(&mut processor);
    assert_eq!(
        has(&mut controller, id::GAIN),
        (0.75, 0.75),
        "the processor's and the controller's"
    );
    end(controller, processor);
}

/// As a plugin server calls the host when its client's block is late: the push has the turn of
/// when it was sent, the restore a later one, and the block begins after the load.
fn over_a_push_not_begun(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, None);
    let state = state_with(&mut controller, &mut processor, id::GAIN, 0.75);
    // A server's own processor is a local one, which a client's does not reach.
    let Processor::Local(local, _) = &mut processor else {
        return end(controller, processor);
    };
    // Older than any turn drawn here.
    local.pushed_at(1);
    controller
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    push_value(&mut processor, 0, id::GAIN, 0.25);
    run(&mut processor);
    if let Processor::Local(local, _) = &processor {
        let left_out = local.counts().input_params_lost;
        assert_eq!(
            left_out,
            Losses::refused(1),
            "the change left out is counted"
        );
    }
    assert_eq!(
        has(&mut controller, id::GAIN),
        (0.75, 0.75),
        "the processor's and the controller's"
    );
    end(controller, processor);
}

/// Three values are set for a block with room for two, and a change of the third is pushed.
fn a_push_takes_the_waiting_value(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, Some(2));
    set(&mut controller, id::GAIN, 0.25);
    set(&mut controller, id::MODE, 1.0);
    set(&mut controller, id::TONE, 0.875);
    push_value(&mut processor, 0, id::TONE, 0.25);
    for _ in 0..3 {
        run(&mut processor);
    }
    // In the host's terms, which for VST 3 are the edit controller's: a take tells it what the blocks
    // gave.
    drop(controller.take_notices());
    let tone = controller.value(ParamId::new(id::TONE)).expect("a value");
    assert!((tone.get() - 0.25).abs() < 1e-6, "Tone is {}", tone.get());
    end(controller, processor);
}

/// A push replaces a value while another waits for room.
fn a_replaced_value_is_not_pending(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, Some(2));
    set(&mut controller, id::GAIN, 0.25);
    set(&mut controller, id::MODE, 1.0);
    set(&mut controller, id::TONE, 0.875);
    push_value(&mut processor, 0, id::MODE, 0.0);
    run(&mut processor);
    let pending = controller.pending();
    assert!(
        pending.iter().all(|&(param, _)| param.get() != id::MODE),
        "{pending:?}"
    );
    end(controller, processor);
}

/// A block runs while the load's second pending value is on its way to the controller.
fn all_or_none(context: &CaseContext<'_>) {
    let gate = Gate::new(context, "set");
    let (mut controller, mut processor) = start(context, None);
    let mut state = controller.save(StatePurpose::Project).expect("a save");
    state.pending = vec![
        (ParamId::new(id::GAIN), n(0.25)),
        (ParamId::new(id::TONE), n(0.875)),
    ];
    let before = saved(&mut controller).records.len();
    gate.shut();
    thread::scope(|scope| {
        scope.spawn(|| {
            gate.await_the_plugin();
            run(&mut processor);
            gate.open();
        });
        controller
            .restore(&state, StatePurpose::Project)
            .expect("a restore");
    });
    let records = saved(&mut controller).records.split_off(before);
    let given: Vec<(u32, f64)> = records
        .iter()
        .filter(|r| r.kind == Kind::ParamIn)
        .map(|r| (r.id, r.value))
        .collect();
    assert!(
        given.is_empty() || given.len() == 2,
        "the block during the load was given {given:?}"
    );
    end(controller, processor);
}

/// A value no block has brought to the plugin, a save on its way, and a preset asked for before the
/// save is answered.
fn save_before_a_preset(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, None);
    set(&mut controller, id::GAIN, 0.25);
    let save = controller.begin_save(StatePurpose::Project);
    controller
        .load_preset(PresetLocation::Plugin, Some("pad"))
        .expect("loaded");
    let state = controller.finish_save(save).expect("a save");
    controller
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    run(&mut processor);
    let (processor_has, _) = has(&mut controller, id::GAIN);
    assert!(
        processor_has == 0.25 || processor_has == preset::GAIN,
        "the saved state gives Gain {processor_has}"
    );
    end(controller, processor);
}

/// The values the app was told the plugin's user gave `param`.
fn told(controller: &mut Controller, param: u32) -> Vec<f64> {
    controller
        .take_notices()
        .into_iter()
        .filter_map(|notice| match notice {
            Notice::Edit {
                id,
                kind: EditKind::Value(value),
            } if id.get() == param => Some(value.get()),
            _ => None,
        })
        .collect()
}

/// The plugin edits `Gain` while it loads a state that has a pending value for it.
fn reported_in_a_load(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, None);
    let before = saved(&mut controller);
    let blob = trigger_blob(&before, 0, trigger::EDIT_LONE, None);
    let mut state = scripted(false, blob);
    state.pending = vec![(ParamId::new(id::GAIN), n(0.5))];
    let _ = controller.take_notices();
    controller
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    let mut told_values = told(&mut controller, id::GAIN);
    run(&mut processor);
    run(&mut processor);
    told_values.extend(told(&mut controller, id::GAIN));
    let (processor_has, controller_has) = has(&mut controller, id::GAIN);
    assert_eq!((processor_has, controller_has), (0.5, 0.5));
    assert!(
        told_values.last().is_none_or(|&last| last == 0.5),
        "the app was told {told_values:?}"
    );
    end(controller, processor);
}

/// Configures the plugin to have its knob turned at the next track.
fn knob_at_track(controller: &mut Controller) {
    let before = saved(controller);
    let blob = trigger_blob(&before, 0, trigger::EDIT_AT_TRACK, None);
    controller
        .restore(&scripted(false, blob), StatePurpose::Project)
        .expect("the script");
}

/// The knob is turned to 0.125, and the app sets 0.75 before it has heard of it.
fn set_after_the_knob(context: &CaseContext<'_>) {
    let gate = Gate::new(context, "track");
    let (mut controller, mut processor) = start(context, None);
    knob_at_track(&mut controller);
    gate.shut();
    let mut reply = controller.begin_set_track(&TrackInfo::default());
    gate.await_the_plugin();
    set(&mut controller, id::GAIN, 0.75);
    run(&mut processor);
    gate.open();
    reply.wait_timeout(LIMIT).expect("the track");
    controller.wait_for_the_controller();
    run(&mut processor);
    run(&mut processor);
    // The knob was turned before the call of `set`, which is the newer.
    assert_eq!(
        has(&mut controller, id::GAIN),
        (0.75, 0.75),
        "the processor's and the controller's"
    );
    end(controller, processor);
}

/// A block with a pushed change runs, and is told the controller, before the server has handled the
/// app's earlier `set`.
fn block_before_a_set(context: &CaseContext<'_>) {
    let gate = Gate::new(context, "track");
    let (mut controller, mut processor) = start(context, None);
    gate.shut();
    let mut reply = controller.begin_set_track(&TrackInfo::default());
    gate.await_the_plugin();
    set(&mut controller, id::GAIN, 0.25);
    push_value(&mut processor, 0, id::GAIN, 0.875);
    run(&mut processor);
    gate.open();
    reply.wait_timeout(LIMIT).expect("the track");
    run(&mut processor);
    run(&mut processor);
    assert_eq!(has(&mut controller, id::GAIN), (0.875, 0.875));
    end(controller, processor);
}
