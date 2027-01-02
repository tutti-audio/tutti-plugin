//! The cases of the state: `Plugin::{save, restore}`, `Controller::{save, restore}` and what a deactivation gives back,
//! checked against the calls the test plugin records and the values it saves. A state the cases restore is written by
//! the cases themselves (`blob`), so what is expected of it is not what the test plugin answered.

use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::hosting::{Controller, Plugin, Processor};
use tutti_plugin_host::Output;
use tutti_plugin_types::{Capacity, ErrorKind, Notice, ParamChange, ParamId, State, StatePurpose};
use tutti_shared_plugin::transcript::{self, Kind, Saved};

use crate::cases::{
    Case, CaseContext, close, controller_transcripts, last_given, load, loads, refuse_flushes,
    transcripts, trigger_controller, trigger_plugin,
};
use crate::events::{FRAMES, n, param_changes, run, start, start_with};
use crate::process::{Audio, block_here, end, layout, main_signal, on_audio_thread, setup};
use crate::spec::{STATE_VALUES, id, script, trigger};
use crate::{Format, spec};

pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        ("a_saved_state_restores_into_a_second_plugin", inactive),
        ("a_saved_state_restores_into_a_second_active_plugin", active),
        ("a_pending_value_is_saved", pending_saved),
        (
            "a_restore_gives_the_plugin_its_pending_values",
            pending_restored,
        ),
        (
            "pending_values_are_set_after_an_inactive_restore",
            pending_after_activation,
        ),
        (
            "a_value_set_before_a_restore_is_not_given_after_it",
            set_before,
        ),
        (
            "a_pending_value_the_plugin_cannot_take_is_returned",
            returned,
        ),
        ("restores_while_blocks_run", while_blocks_run),
        ("a_state_marked_dirty_by_its_restore_says_so", dirty),
        ("an_empty_state_calls_nothing", empty),
        ("a_refused_save_is_an_error", refused_save),
        (
            "a_refused_restore_keeps_the_waiting_values",
            refused_restore,
        ),
        ("a_state_that_ends_early_is_refused", ends_early),
        ("a_deactivation_returns_the_pending_values", deactivated),
        ("the_plugin_is_told_what_a_state_is_for", told_the_purpose),
    ];
    if format != Format::Au {
        list.extend([
            (
                "a_values_change_of_an_inactive_plugin_is_read_at_once",
                inactive_values_change as Case,
            ),
            (
                "an_edit_a_restore_brings_does_not_replace_its_pending_value",
                edit_in_a_restore,
            ),
            (
                "a_flushed_edit_a_restore_brings_does_not_replace_its_pending_value",
                flushed_edit_in_a_restore,
            ),
            (
                "an_edit_of_an_inactive_plugin_replaces_what_was_left_pending",
                inactive_edit,
            ),
            (
                "a_refused_activation_keeps_the_pending_values",
                pending_over_a_refused_activation,
            ),
            (
                "a_restore_replaces_the_pending_values_of_an_inactive_plugin",
                pending_replaced_by_a_restore,
            ),
            (
                "an_inactive_restore_returns_the_pending_values_it_does_not_keep",
                pending_not_kept,
            ),
        ]);
    }
    if format == Format::Clap {
        list.extend([
            (
                "a_values_change_in_a_flush_is_read_at_once",
                flushed_values_change as Case,
            ),
            (
                "a_values_change_in_a_deactivations_flush_is_read_at_once",
                values_change_at_a_deactivation,
            ),
            (
                "an_edit_in_a_deactivations_flush_replaces_what_was_left_pending",
                edit_at_a_deactivation,
            ),
            (
                "a_values_change_in_a_restores_flush_does_not_replace_its_pending_value",
                flushed_values_change_in_a_restore,
            ),
        ]);
    }
    if format != Format::Au {
        list.push((
            "a_refused_activation_keeps_the_notices_taken_in",
            notices_over_a_refused_activation,
        ));
    }
    if format == Format::Vst3 {
        list.push((
            "a_kept_value_the_plugin_refuses_at_the_activation_is_reported",
            kept_value_refused,
        ));
    }
    if format == Format::Au {
        // Apple's interface has no dirty state and no refusal of a load, and in process no value of the controller's
        // waits for a block: a server adds those cases.
        list.retain(|(name, _)| {
            !matches!(
                *name,
                "a_state_marked_dirty_by_its_restore_says_so"
                    | "a_refused_restore_keeps_the_waiting_values"
            )
        });
    } else {
        list.extend(waiting_value_cases());
    }
    list.extend(format_cases(format));
    list
}

/// The cases over a value set for an active plugin that no block has given it.
pub(crate) fn waiting_value_cases() -> Vec<(&'static str, Case)> {
    vec![
        (
            "a_value_set_with_no_block_survives_a_save",
            survives_a_deactivation,
        ),
        ("a_restore_drops_a_value_waiting_for_room", waiting_before),
    ]
}

/// What each part of `state` says it was saved and last loaded for.
fn purposes(format: Format, state: &State) -> Vec<(u32, u32)> {
    [Some(&state.component), state.controller.as_ref()]
        .into_iter()
        .flatten()
        .map(|bytes| {
            let saved =
                transcript::parse(&own(format, bytes)).expect("the test plugin saves a transcript");
            (saved.saved_for, saved.loaded_for)
        })
        .collect()
}

/// The two purposes, each with the other, so that what a save is told is not what the load before it was.
const PURPOSES: [(StatePurpose, u32, StatePurpose, u32); 2] = [
    (
        StatePurpose::Preset,
        Saved::PRESET,
        StatePurpose::Project,
        Saved::PROJECT,
    ),
    (
        StatePurpose::Project,
        Saved::PROJECT,
        StatePurpose::Preset,
        Saved::PRESET,
    ),
];

/// CLAP's one part, VST 3's two.
fn parts(format: Format, expected: (u32, u32)) -> Vec<(u32, u32)> {
    vec![expected; spec::state_parts(format)]
}

fn told_the_purpose(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    for (saving, saved_for, loading, loaded_for) in PURPOSES {
        let state = plugin.save(saving).expect("a save");
        plugin.restore(&state, loading).expect("a restore");
        let state = plugin.save(saving).expect("a save");
        assert_eq!(
            purposes(context.format, &state),
            parts(context.format, (saved_for, loaded_for))
        );
    }
    let layout = layout(context, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    for (saving, saved_for, loading, loaded_for) in PURPOSES {
        let state = controller.save(saving).expect("a save");
        controller.restore(&state, loading).expect("a restore");
        let state = controller.save(saving).expect("a save");
        assert_eq!(
            purposes(context.format, &state),
            parts(context.format, (saved_for, loaded_for))
        );
    }
    close(crate::cases::deactivate(controller, processor));
}

/// Without `clap.state-context` the plugin's `clap.state` is used, which is told nothing.
fn no_state_context(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::NO_STATE_CONTEXT);
    let state = plugin.save(StatePurpose::Preset).expect("a save");
    plugin
        .restore(&state, StatePurpose::Preset)
        .expect("a restore");
    let state = plugin.save(StatePurpose::Preset).expect("a save");
    assert_eq!(purposes(context.format, &state), [(0, 0)]);
    close(plugin);
}

fn format_cases(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        Format::Clap => vec![
            ("a_controllers_part_is_invalid_input", a_part_too_many),
            (
                "a_plugin_with_no_state_context_uses_its_state",
                no_state_context,
            ),
            ("a_plugin_with_no_state_cannot_be_saved", no_extension),
        ],
        Format::Au => vec![
            ("a_controllers_part_is_invalid_input", a_part_too_many),
            (
                "a_restore_drops_a_processors_value_waiting_for_room",
                processor_waiting_before,
            ),
        ],
        Format::Vst3 => vec![
            (
                "a_single_component_plugin_has_its_editors_state",
                single_component,
            ),
            ("a_part_not_implemented_is_empty", not_implemented),
            (
                "an_edit_made_during_a_restore_reaches_the_processor",
                edit_during_a_restore,
            ),
            ("a_refused_controller_part_is_named", refused_controller),
            (
                "an_earlier_blocks_value_is_not_told_after_a_restore",
                earlier_block,
            ),
            ("a_change_starts_from_the_restored_value", point_before),
            (
                "an_edit_not_yet_read_is_the_states_to_replace",
                edit_before_restore,
            ),
            (
                "an_edit_not_read_before_an_inactive_restore_is_the_states_to_replace",
                edit_before_inactive_restore,
            ),
            (
                "an_edit_made_during_an_inactive_restore_reaches_the_processor",
                edit_during_an_inactive_restore,
            ),
            (
                "a_failed_inactive_restore_keeps_an_edit_not_yet_read",
                edit_before_a_failed_inactive_restore,
            ),
            ("an_edit_not_yet_read_is_pending", edit_pending),
            (
                "a_blocks_value_is_the_controllers_at_a_deactivation",
                told_at_deactivation,
            ),
            (
                "a_blocks_value_is_in_the_controllers_part_of_a_save",
                told_at_save,
            ),
            ("a_save_does_not_undo_a_values_change", change_not_told_over),
        ],
    }
}

/// The bytes a format's state has for the test plugin's own `blob`: an Audio Unit's is a property list that holds it.
fn bytes(format: Format, blob: Vec<u8>) -> Vec<u8> {
    match format {
        Format::Clap | Format::Vst3 => blob,
        Format::Au => crate::au::property_list(&blob),
    }
}

/// The test plugin's own bytes in a format's state.
fn own(format: Format, bytes: &[u8]) -> Vec<u8> {
    match format {
        Format::Clap | Format::Vst3 => bytes.to_vec(),
        Format::Au => crate::au::blob_of(bytes),
    }
}

/// The values a host that is given no block still owes the plugin, see
/// [`CaseContext::sets_at_the_call`].
fn owed(context: &CaseContext<'_>, values: &[(u32, f64)]) -> Vec<(u32, f64)> {
    match context.sets_at_the_call() {
        true => Vec::new(),
        false => values.to_vec(),
    }
}

/// The test plugin's own state with the script `word`, the values `values` and nothing else.
fn blob(word: u32, values: [f64; 6]) -> Vec<u8> {
    transcript::encode(&Saved {
        word,
        values,
        ..Saved::default()
    })
}

fn saved(format: Format, word: u32) -> State {
    State::new(bytes(format, blob(word, STATE_VALUES)))
}

/// [`STATE_VALUES`] with `Gain` at `gain`.
fn with_gain(format: Format, gain: f64) -> State {
    let mut values = STATE_VALUES;
    values[id::GAIN as usize] = gain;
    State::new(bytes(format, blob(0, values)))
}

/// The state that carries the trigger `trigger`, which the test plugin tells its host as it takes it.
fn triggered(format: Format, trigger: u8) -> State {
    let mut values = STATE_VALUES;
    values[id::SCRIPT as usize] = f64::from(trigger) / 255.0;
    State::new(bytes(format, blob(0, values)))
}

fn pairs(values: &[(u32, f64)]) -> Vec<(ParamId, tutti_units::Normalized)> {
    values
        .iter()
        .map(|&(id, value)| (ParamId::new(id), n(value)))
        .collect()
}

fn pending(controller: &Controller) -> Vec<(u32, f64)> {
    controller
        .pending()
        .into_iter()
        .map(|(id, value)| (id.get(), value.get()))
        .collect()
}

fn set(controller: &mut Controller, param: u32, value: f64) {
    controller
        .set(ParamId::new(param), n(value))
        .unwrap_or_else(|e| panic!("set {param}: {e}"));
}

#[track_caller]
fn assert_value(controller: &mut Controller, param: u32, expected: f64) {
    let found = controller
        .value(ParamId::new(param))
        .unwrap_or_else(|e| panic!("value {param}: {e}"))
        .get();
    assert!(
        (found - expected).abs() < 1e-9,
        "parameter {param} is {found}, not {expected}"
    );
}

fn restore(controller: &mut Controller, state: &State) {
    let refused = controller
        .restore(state, StatePurpose::Project)
        .unwrap_or_else(|e| panic!("restore: {e}"));
    assert!(refused.is_empty(), "{refused:?}");
}

fn activate(context: &CaseContext<'_>, plugin: Plugin) -> (Controller, Processor<f32>) {
    plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"))
}

/// The parameters the processor was given, with their values.
fn given(controller: &mut Controller) -> Vec<(u32, f64)> {
    param_changes(controller)
        .into_iter()
        .map(|(id, value, _)| (id, value))
        .collect()
}

/// The component's (or CLAP's one object's) script word and values as it saves them now.
fn has(format: Format, state: &State) -> (u32, [f64; 6]) {
    let saved = transcript::parse(&own(format, &state.component))
        .expect("the test plugin saves a transcript");
    (saved.word, saved.values)
}

/// `Gain`'s default, -6 dB of -12..=0, normalized.
const DEFAULT_GAIN: f64 = 0.5;

/// What the plugin was given of a restore of `state`: VST 3's controller is shown the component's bytes and then given
/// its own, each read from its start (the record's `id` is the bytes read), after the component's bytes it was shown
/// when it was created; a VST 3 component and CLAP's one object are given one state.
#[track_caller]
fn assert_restored(context: &CaseContext<'_>, transcripts: &[Saved], state: &State) {
    let calls = |saved: &Saved| -> Vec<(Kind, usize)> {
        saved
            .records
            .iter()
            .filter(|r| matches!(r.kind, Kind::Restore | Kind::ComponentState))
            .map(|r| (r.kind, r.id as usize))
            .collect()
    };
    let component = own(context.format, &state.component).len();
    assert_eq!(calls(&transcripts[0]), [(Kind::Restore, component)]);
    match context.format {
        Format::Clap | Format::Au => assert!(state.controller.is_none()),
        Format::Vst3 => {
            let own = state
                .controller
                .as_ref()
                .expect("a controller's part")
                .len();
            let calls = calls(&transcripts[1]);
            let (created, restored) = calls.split_first().expect("a call");
            assert_eq!(created.0, Kind::ComponentState, "at its creation");
            assert_eq!(
                restored,
                [(Kind::ComponentState, component), (Kind::Restore, own)]
            );
        }
    }
}

fn inactive(context: &CaseContext<'_>) {
    let mut first = load(context);
    first
        .restore(&saved(context.format, script::LEVEL), StatePurpose::Project)
        .expect("a restore");
    let state = first.save(StatePurpose::Project).expect("a save");
    assert_eq!(has(context.format, &state), (script::LEVEL, STATE_VALUES));
    assert_eq!(state.pending, []);
    let mut second = load(context);
    second
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    let records = transcripts(&mut second);
    assert_restored(context, &records, &state);
    for object in &records {
        assert_eq!((object.word, object.values), (script::LEVEL, STATE_VALUES));
    }
    close(first);
    close(second);
}

fn active(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    plugin
        .restore(&saved(context.format, script::LEVEL), StatePurpose::Project)
        .expect("a restore");
    let (mut first, first_processor) = activate(context, plugin);
    let state = first.save(StatePurpose::Project).expect("a save");
    assert_eq!(has(context.format, &state), (script::LEVEL, STATE_VALUES));
    assert_eq!(state.pending, []);
    let (mut second, mut processor) = activate(context, load(context));
    restore(&mut second, &state);
    assert_restored(context, &controller_transcripts(&mut second), &state);
    for param in [id::GAIN, id::MODE] {
        assert_value(&mut second, param, STATE_VALUES[param as usize]);
    }
    let tone = spec::read_tone(context.format, STATE_VALUES[id::TONE as usize]);
    assert_value(&mut second, id::TONE, tone);
    // The script came too: `Level` renders the gain, -9 dB at 0.25.
    assert_eq!(run(&mut processor), vec![-9.0; 64]);
    assert_eq!(
        given(&mut second),
        [],
        "a restore gives no values of its own"
    );
    end(first, first_processor);
    end(second, processor);
}

fn pending_saved(context: &CaseContext<'_>) {
    let (mut first, first_processor) = start(context, 0);
    set(&mut first, id::GAIN, 0.25);
    let state = first.save(StatePurpose::Project).expect("a save");
    let waiting = owed(context, &[(id::GAIN, 0.25)]);
    assert_eq!(state.pending, pairs(&waiting));
    // An Audio Unit is told of the value at once, in a server too, where it is also owed.
    let in_bytes = if context.format == Format::Au {
        0.25
    } else {
        DEFAULT_GAIN
    };
    assert_eq!(has(context.format, &state).1[id::GAIN as usize], in_bytes);
    let (mut second, mut processor) = start(context, 0);
    restore(&mut second, &state);
    let component = &controller_transcripts(&mut second)[0];
    assert_eq!(component.values[id::GAIN as usize], in_bytes);
    assert_eq!(pending(&second), waiting);
    assert_value(&mut second, id::GAIN, 0.25);
    run(&mut processor);
    // An Audio Unit was set by the restore, in a server too, so its block is given nothing.
    let sent: Vec<_> = match context.format {
        Format::Au => Vec::new(),
        Format::Clap | Format::Vst3 => waiting
            .iter()
            .map(|&(param, value)| (param, spec::sent(context.format, param, value)))
            .collect(),
    };
    assert_eq!(given(&mut second), sent);
    assert_eq!(pending(&second), []);
    end(first, first_processor);
    end(second, processor);
}

/// The plugin gets the pending value of a restored state over what the state's own bytes hold: the first block plays
/// it, and the plugin saves it.
fn pending_restored(context: &CaseContext<'_>) {
    let mut values = STATE_VALUES;
    values[id::GAIN as usize] = DEFAULT_GAIN;
    let mut state = State::new(bytes(context.format, blob(script::LEVEL, values)));
    state.pending = pairs(&[(id::GAIN, 0.25)]);
    let (mut controller, mut processor) = start(context, 0);
    restore(&mut controller, &state);
    if context.format == Format::Au {
        // The unit has it before any block.
        let saved = controller.save(StatePurpose::Project).expect("a save");
        assert_eq!(has(context.format, &saved).1[id::GAIN as usize], 0.25);
        // A flush gives a unit nothing, so a server still lists the value: only a block ends that.
        let mut out = Output::new(&Capacity::default());
        on_audio_thread(|| processor.flush(&mut out)).expect("a flush");
        let listed = match context.sets_at_the_call() {
            true => Vec::new(),
            false => vec![(id::GAIN, 0.25)],
        };
        assert_eq!(pending(&controller), listed);
    }
    assert_eq!(run(&mut processor), vec![-9.0; FRAMES]);
    assert_eq!(pending(&controller), []);
    assert_value(&mut controller, id::GAIN, 0.25);
    let saved = controller.save(StatePurpose::Project).expect("a save");
    assert_eq!(has(context.format, &saved).1[id::GAIN as usize], 0.25);
    assert_eq!(saved.pending, []);
    end(controller, processor);
}

fn pending_after_activation(context: &CaseContext<'_>) {
    let (mut first, first_processor) = start(context, 0);
    set(&mut first, id::GAIN, 0.25);
    let state = first.save(StatePurpose::Project).expect("a save");
    let mut plugin = load(context);
    plugin
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    let waiting = owed(context, &[(id::GAIN, 0.25)]);
    let in_bytes = if context.format == Format::Au {
        0.25
    } else {
        DEFAULT_GAIN
    };
    assert_eq!(
        transcripts(&mut plugin)[0].values[id::GAIN as usize],
        in_bytes
    );
    let (mut second, mut processor) = activate(context, plugin);
    for &(param, value) in &state.pending {
        second.set(param, value).expect("a value");
    }
    second.wait_for_the_controller();
    run(&mut processor);
    let sent: Vec<_> = waiting
        .iter()
        .map(|&(param, value)| (param, spec::sent(context.format, param, value)))
        .collect();
    assert_eq!(given(&mut second), sent);
    assert_value(&mut second, id::GAIN, 0.25);
    end(first, first_processor);
    end(second, processor);
}

fn set_before(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    set(&mut controller, id::GAIN, 0.875);
    restore(&mut controller, &saved(context.format, 0));
    assert_eq!(pending(&controller), []);
    assert_value(&mut controller, id::GAIN, 0.25);
    run(&mut processor);
    assert_eq!(given(&mut controller), []);
    assert_value(&mut controller, id::GAIN, 0.25);
    end(controller, processor);
}

/// As [`waiting_before`], with the values set on the processor.
fn processor_waiting_before(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.param_changes = NonZeroU32::new(1).expect("one");
    });
    for (id, value) in [(id::GAIN, 0.875), (id::MODE, 1.0)] {
        let id = ParamId::new(id);
        processor
            .set_value(ParamChange {
                id,
                value: n(value),
            })
            .expect("a value");
    }
    run(&mut processor);
    assert!(processor.has_pending_values());
    restore(&mut controller, &saved(context.format, 0));
    assert!(!processor.has_pending_values());
    run(&mut processor);
    assert_eq!(
        given(&mut controller),
        [(id::GAIN, spec::sent(context.format, id::GAIN, 0.875))]
    );
    assert_value(&mut controller, id::MODE, 2.0 / 3.0);
    end(controller, processor);
}

/// With room for one value a block, the processor has swept `Mode`'s and not given it when the state comes. The blocks,
/// the first after the restore among them, run inside `assert_no_alloc`.
fn waiting_before(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.param_changes = NonZeroU32::new(1).expect("one");
    });
    set(&mut controller, id::GAIN, 0.875);
    set(&mut controller, id::MODE, 1.0);
    controller.wait_for_the_controller();
    run(&mut processor);
    restore(&mut controller, &saved(context.format, 0));
    assert_eq!(pending(&controller), []);
    run(&mut processor);
    run(&mut processor);
    assert_eq!(
        given(&mut controller),
        [(id::GAIN, spec::sent(context.format, id::GAIN, 0.875))]
    );
    assert_value(&mut controller, id::MODE, 2.0 / 3.0);
    end(controller, processor);
}

/// The plugin edits a value as it takes the state, which is newer than the state's. The next block has it, with no take
/// of the notices before.
fn edit_during_a_restore(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    set(&mut controller, id::GAIN, 0.875);
    restore(
        &mut controller,
        &triggered(context.format, trigger::EDIT_LONE),
    );
    assert_eq!(pending(&controller), [(id::GAIN, 0.125)]);
    assert_value(&mut controller, id::GAIN, 0.125);
    run(&mut processor);
    assert_eq!(given(&mut controller), [(id::GAIN, 0.125)]);
    end(controller, processor);
}

fn returned(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, 0);
    let mut state = saved(context.format, 0);
    state.pending = pairs(&[(99, 0.5), (id::METER, 0.5), (id::GAIN, 0.125)]);
    let refused = controller
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    let refused: Vec<(u32, ErrorKind)> = refused.iter().map(|(p, e)| (p.get(), e.kind())).collect();
    assert_eq!(
        refused,
        [(99, ErrorKind::NotFound), (id::METER, ErrorKind::Refused)]
    );
    assert_eq!(pending(&controller), owed(context, &[(id::GAIN, 0.125)]));
    assert_value(&mut controller, id::GAIN, 0.125);
    end(controller, processor);
}

/// An audio thread runs a bounded number of blocks, with room for one value each, while the main thread sets values
/// and restores. Every block runs, and once it has stopped a restore still ends at its own values.
fn while_blocks_run(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.param_changes = NonZeroU32::new(1).expect("one");
    });
    let mut state = saved(context.format, 0);
    state.pending = pairs(&[(id::TONE, 0.125)]);
    let started = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let inputs = [main_signal(2, 64)];
            let mut outputs = [Audio::unwritten(2, 64)];
            for _ in 0..2_000 {
                block_here(&mut processor, 64, None, &inputs, &mut outputs).expect("a block");
                started.store(true, Ordering::Release);
            }
        });
        while !started.load(Ordering::Acquire) && !audio.is_finished() {
            std::thread::yield_now();
        }
        for round in 0..200 {
            set(&mut controller, id::GAIN, f64::from(round % 8) / 8.0);
            set(&mut controller, id::MODE, 1.0);
            restore(&mut controller, &state);
        }
        audio.join().expect("the audio thread ran its blocks");
    });
    set(&mut controller, id::GAIN, 0.875);
    set(&mut controller, id::MODE, 1.0);
    restore(&mut controller, &state);
    for _ in 0..3 {
        run(&mut processor);
    }
    assert_eq!(pending(&controller), []);
    assert_value(&mut controller, id::GAIN, 0.25);
    assert_value(&mut controller, id::MODE, 2.0 / 3.0);
    assert_value(&mut controller, id::TONE, 0.125);
    end(controller, processor);
}

fn dirty(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context, 0);
    let _ = controller.take_notices();
    restore(&mut controller, &saved(context.format, 0));
    assert_eq!(controller.take_notices(), [], "a restore raises none");
    restore(&mut controller, &triggered(context.format, trigger::DIRTY));
    assert_eq!(controller.take_notices(), [Notice::StateDirty]);
    end(controller, processor);
    let mut plugin = load(context);
    plugin
        .restore(
            &triggered(context.format, trigger::DIRTY),
            StatePurpose::Project,
        )
        .expect("a restore");
    let (mut controller, processor) = activate(context, plugin);
    assert!(controller.take_notices().contains(&Notice::StateDirty));
    end(controller, processor);
}

fn empty(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    let before = loads(&transcripts(&mut plugin));
    plugin
        .restore(&State::default(), StatePurpose::Project)
        .expect("nothing to restore");
    assert_eq!(loads(&transcripts(&mut plugin)), before);
    let (mut controller, processor) = activate(context, plugin);
    restore(&mut controller, &State::default());
    assert_eq!(loads(&controller_transcripts(&mut controller)), before);
    end(controller, processor);
}

#[track_caller]
fn assert_error<T: std::fmt::Debug>(
    result: Result<T, tutti_plugin_types::Error>,
    kind: ErrorKind,
    names: &str,
) {
    let error = result.expect_err("refused");
    assert_eq!(error.kind(), kind, "{error}");
    assert!(error.reason().contains(names), "{error}");
}

/// What names the part a format's plugin, or VST 3's component, refuses.
fn first_part(format: Format) -> &'static str {
    match format {
        Format::Clap => "plugin's state",
        Format::Vst3 => "component's state",
        Format::Au => "plugin's state",
    }
}

fn refused_save(context: &CaseContext<'_>) {
    let names = first_part(context.format);
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::REFUSE_SAVE);
    let result = plugin.save(StatePurpose::Project).map(drop);
    assert!(
        result
            .as_ref()
            .is_err_and(|e| e.reason().starts_with("save: "))
    );
    // A unit refuses a save by giving no state, which says nothing of why.
    let kind = match context.format {
        Format::Clap | Format::Vst3 => ErrorKind::Refused,
        Format::Au => ErrorKind::Malformed,
    };
    assert_error(result, kind, names);
    let (mut controller, processor) = activate(context, plugin);
    assert_error(
        controller.save(StatePurpose::Project).map(drop),
        kind,
        names,
    );
    end(controller, processor);
}

/// The plugin refuses the load: the value waiting before it still is, and nothing of the state's pending is set. VST
/// 3's controller is not shown a state its component refused.
fn refused_restore(context: &CaseContext<'_>) {
    let names = first_part(context.format);
    let mut state = saved(context.format, 0);
    state.pending = pairs(&[(id::MODE, 1.0)]);
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::REFUSE_LOAD);
    let before = loads(&transcripts(&mut plugin));
    let result = plugin.restore(&state, StatePurpose::Project);
    assert!(
        result
            .as_ref()
            .is_err_and(|e| e.reason().starts_with("restore: "))
    );
    assert_error(result, ErrorKind::Refused, names);
    assert_eq!(loads(&transcripts(&mut plugin)), before);
    close(plugin);

    let (mut controller, mut processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::REFUSE_LOAD, None);
    set(&mut controller, id::GAIN, 0.875);
    assert_error(
        controller.restore(&state, StatePurpose::Project),
        ErrorKind::Refused,
        names,
    );
    assert_eq!(pending(&controller), [(id::GAIN, 0.875)]);
    run(&mut processor);
    assert_eq!(
        given(&mut controller),
        [(id::GAIN, spec::sent(context.format, id::GAIN, 0.875))]
    );
    end(controller, processor);
}

fn ends_early(context: &CaseContext<'_>) {
    let mut state = saved(context.format, 0);
    state.component.pop();
    let mut plugin = load(context);
    // Apple's interface has no refusal of a state: what the unit is not given is a list cut short.
    let kind = match context.format {
        Format::Clap | Format::Vst3 => ErrorKind::Refused,
        // Bytes that are no property list are the caller's mistake.
        Format::Au => ErrorKind::InvalidInput,
    };
    assert_error(
        plugin.restore(&state, StatePurpose::Project),
        kind,
        first_part(context.format),
    );
    close(plugin);
}

fn deactivated(context: &CaseContext<'_>) {
    let values = pairs(&owed(context, &[(id::GAIN, 0.25), (id::MODE, 1.0)]));
    let (mut controller, processor) = start(context, 0);
    refuse_flushes(context.format, &mut controller, 0);
    set(&mut controller, id::MODE, 1.0);
    set(&mut controller, id::GAIN, 0.25);
    let gone = controller.deactivate(processor).expect("a deactivation");
    assert_eq!(gone.pending, values);
    close(gone.plugin);

    // Swept by a block that had room for one.
    let (mut controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.param_changes = NonZeroU32::new(1).expect("one");
    });
    refuse_flushes(context.format, &mut controller, 0);
    set(&mut controller, id::GAIN, 0.25);
    set(&mut controller, id::MODE, 1.0);
    controller.wait_for_the_controller();
    run(&mut processor);
    // The first went with the block; the second had no room, and alone is pending.
    let gone = controller.deactivate(processor).expect("a deactivation");
    let untaken = pairs(&owed(context, &[(id::MODE, 1.0)]));
    assert_eq!(gone.pending, untaken);
    close(gone.plugin);

    let (mut controller, mut processor) = start(context, 0);
    // A value that the block left would come back as pending.
    refuse_flushes(context.format, &mut controller, 0);
    set(&mut controller, id::GAIN, 0.25);
    controller.wait_for_the_controller();
    run(&mut processor);
    let gone = controller.deactivate(processor).expect("a deactivation");
    assert_eq!(gone.pending, []);
    close(gone.plugin);
}

/// A CLAP plugin has one state: a controller's part is refused before the plugin is called, and a waiting value stays.
fn a_part_too_many(context: &CaseContext<'_>) {
    let mut state = saved(context.format, 0);
    state.controller = Some(Vec::new());
    let mut plugin = load(context);
    let before = loads(&transcripts(&mut plugin));
    assert_error(
        plugin.restore(&state, StatePurpose::Project),
        ErrorKind::InvalidInput,
        "controller",
    );
    assert_eq!(loads(&transcripts(&mut plugin)), before);
    let (mut controller, processor) = activate(context, plugin);
    set(&mut controller, id::GAIN, 0.875);
    assert_error(
        controller.restore(&state, StatePurpose::Project),
        ErrorKind::InvalidInput,
        "controller",
    );
    assert_eq!(pending(&controller), owed(context, &[(id::GAIN, 0.875)]));
    assert_eq!(loads(&controller_transcripts(&mut controller)), before);
    end(controller, processor);
}

/// Without `clap.state` a save is `Unsupported`, and so is a restore of anything but an empty state.
fn no_extension(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::NO_STATE_EXTENSION);
    assert_error(
        plugin.save(StatePurpose::Project).map(drop),
        ErrorKind::Unsupported,
        "clap.state",
    );
    assert_error(
        plugin.restore(&saved(context.format, 0), StatePurpose::Project),
        ErrorKind::Unsupported,
        "clap.state",
    );
    plugin
        .restore(&State::default(), StatePurpose::Project)
        .expect("nothing to restore");
    let (mut controller, processor) = activate(context, plugin);
    assert_error(
        controller.save(StatePurpose::Project).map(drop),
        ErrorKind::Unsupported,
        "clap.state",
    );
    set(&mut controller, id::GAIN, 0.875);
    assert_error(
        controller.restore(&saved(context.format, 0), StatePurpose::Project),
        ErrorKind::Unsupported,
        "clap.state",
    );
    assert_eq!(pending(&controller), [(id::GAIN, 0.875)]);
    restore(&mut controller, &State::default());
    assert_eq!(pending(&controller), []);
    end(controller, processor);
}

/// The VST 3 test plugin's instrument is its own edit controller, and has both states all the same
/// (`vstsinglecomponenteffect.h`). Its component's is its gain's four bytes.
fn single_component(context: &CaseContext<'_>) {
    let mut plugin = crate::cases::load_single_component(context);
    // A state saved without the editor's part still restores.
    let older = State::new(0.25_f32.to_le_bytes().to_vec());
    plugin
        .restore(&older, StatePurpose::Project)
        .expect("a restore");
    let state = plugin.save(StatePurpose::Project).expect("a save");
    assert_eq!(state.component, older.component);
    assert_eq!(
        state.controller.as_deref(),
        Some(&spec::SINGLE_CONTROLLER_STATE[..])
    );
    let mut second = crate::cases::load_single_component(context);
    second
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    assert_eq!(second.save(StatePurpose::Project).expect("a save"), state);
    close(second);
    close(plugin);
}

/// A state of both parts whose component's carries the trigger `trigger`, so that the objects it reaches keep it.
fn both(format: Format, trigger: u8) -> State {
    let mut state = triggered(format, trigger);
    state.controller = Some(blob(0, STATE_VALUES));
    state
}

/// The components' and controllers' loads of one restore, `[component, controller]`, since `before`.
fn loads_since(plugin: &mut Plugin, before: &[usize]) -> Vec<usize> {
    loads(&transcripts(plugin))
        .iter()
        .zip(before)
        .map(|(now, before)| now - before)
        .collect()
}

fn not_implemented(context: &CaseContext<'_>) {
    // A component with no state saves nothing, and its `setState` records nothing; the controller is still shown the
    // bytes and given its own.
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::NO_COMPONENT_STATE);
    let state = plugin
        .save(StatePurpose::Project)
        .expect("not implemented is no error");
    assert_eq!(state.component, Vec::<u8>::new());
    assert!(state.controller.is_some_and(|own| !own.is_empty()));
    let (mut controller, processor) = activate(context, plugin);
    restore(
        &mut controller,
        &both(context.format, trigger::NO_COMPONENT_STATE),
    );
    end(controller, processor);

    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::NO_CONTROLLER_STATE);
    let state = plugin
        .save(StatePurpose::Project)
        .expect("not implemented is no error");
    assert_eq!(state.controller, Some(Vec::new()));
    assert!(!state.component.is_empty());
    plugin
        .restore(
            &both(context.format, trigger::NO_CONTROLLER_STATE),
            StatePurpose::Project,
        )
        .expect("not implemented is no error");
    // The trigger came with the state, so the controller's `setState` is still not implemented.
    assert_eq!(
        plugin
            .save(StatePurpose::Project)
            .expect("a save")
            .controller,
        Some(Vec::new())
    );
    close(plugin);
}

fn refused_controller(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::REFUSE_CONTROLLER_SAVE);
    assert_error(
        plugin.save(StatePurpose::Project).map(drop),
        ErrorKind::Refused,
        "controller's state",
    );
    close(plugin);

    let state = both(context.format, trigger::REFUSE_CONTROLLER_LOAD);
    let mut plugin = load(context);
    let before = loads(&transcripts(&mut plugin));
    assert_error(
        plugin.restore(&state, StatePurpose::Project),
        ErrorKind::Refused,
        "controller's state",
    );
    // The component's part was loaded before it.
    assert_eq!(loads_since(&mut plugin, &before), [1, 1]);
    let (mut controller, processor) = activate(context, plugin);
    set(&mut controller, id::GAIN, 0.875);
    assert_error(
        controller.restore(&state, StatePurpose::Project),
        ErrorKind::Refused,
        "controller's state",
    );
    assert_eq!(pending(&controller), [(id::GAIN, 0.875)]);
    let mut short = both(context.format, 0);
    short.controller = Some(blob(0, STATE_VALUES)[1..].to_vec());
    assert_error(
        controller.restore(&short, StatePurpose::Project),
        ErrorKind::Refused,
        "controller's state",
    );
    end(controller, processor);
}

fn told(controller: &mut Controller) -> Vec<(u32, f64)> {
    controller_transcripts(controller)[1]
        .of(Kind::ControllerSet)
        .map(|r| (r.id, r.value))
        .collect()
}

fn earlier_block(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    crate::events::push_value(&mut processor, 5, id::GAIN, 0.125);
    run(&mut processor);
    restore(&mut controller, &with_gain(context.format, 0.875));
    assert_eq!(controller.take_notices(), []);
    assert_eq!(told(&mut controller), []);
    assert_value(&mut controller, id::GAIN, 0.875);
    end(controller, processor);
}

fn point_before(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    restore(&mut controller, &with_gain(context.format, 0.875));
    crate::events::push_value(&mut processor, 5, id::GAIN, 0.25);
    run(&mut processor);
    assert_eq!(
        param_changes(&mut controller),
        [(id::GAIN, 0.875, 4), (id::GAIN, 0.25, 5)]
    );
    end(controller, processor);
}

/// The user moved `Gain` in the plugin's window before the restore: the notice is still returned, and the processor is
/// not given the value.
fn edit_before_restore(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::EDIT_LONE, None);
    restore(&mut controller, &saved(context.format, 0));
    assert_eq!(pending(&controller), []);
    assert_eq!(
        controller.take_notices(),
        [Notice::Edit {
            id: ParamId::new(id::GAIN),
            kind: tutti_plugin_types::EditKind::Value(n(0.125)),
        }]
    );
    run(&mut processor);
    assert_eq!(given(&mut controller), []);
    assert_value(&mut controller, id::GAIN, 0.25);
    end(controller, processor);
}

/// [`edit_before_restore`] of a plugin that is not active, whose notices are taken after the activation or before it.
fn edit_before_inactive_restore(context: &CaseContext<'_>) {
    let moved = [Notice::Edit {
        id: ParamId::new(id::GAIN),
        kind: tutti_plugin_types::EditKind::Value(n(0.125)),
    }];
    for is_taken_inactive in [false, true] {
        let mut plugin = load(context);
        trigger_plugin(&mut plugin, 0, trigger::EDIT_LONE);
        plugin
            .restore(&saved(context.format, 0), StatePurpose::Project)
            .expect("a restore");
        if is_taken_inactive {
            assert_eq!(edits(plugin.take_notices()), moved);
        }
        let (mut controller, mut processor) = activate(context, plugin);
        let expected: &[Notice] = if is_taken_inactive { &[] } else { &moved };
        assert_eq!(edits(controller.take_notices()), expected);
        assert_eq!(pending(&controller), []);
        run(&mut processor);
        assert_eq!(given(&mut controller), []);
        assert_value(&mut controller, id::GAIN, 0.25);
        end(controller, processor);
    }
}

fn edit_during_an_inactive_restore(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::EDIT_LONE);
    let (mut controller, mut processor) = activate(context, plugin);
    controller.take_notices();
    run(&mut processor);
    assert_eq!(given(&mut controller), [(id::GAIN, 0.125)]);
    end(controller, processor);
}

/// The controller refuses the state, so the edit is still the newest value of `Gain`.
fn edit_before_a_failed_inactive_restore(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::EDIT_LONE);
    assert_error(
        plugin.restore(
            &both(context.format, trigger::REFUSE_CONTROLLER_LOAD),
            StatePurpose::Project,
        ),
        ErrorKind::Refused,
        "controller's state",
    );
    let (mut controller, mut processor) = activate(context, plugin);
    controller.take_notices();
    run(&mut processor);
    assert_eq!(given(&mut controller), [(id::GAIN, 0.125)]);
    end(controller, processor);
}

/// The edits among `notices`.
fn edits(notices: Vec<Notice>) -> Vec<Notice> {
    notices
        .into_iter()
        .filter(|notice| matches!(notice, Notice::Edit { .. }))
        .collect()
}

fn edit_pending(context: &CaseContext<'_>) {
    let edited = pairs(&[(id::GAIN, 0.125)]);
    let (mut controller, processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::EDIT_LONE, None);
    assert_eq!(
        controller
            .save(StatePurpose::Project)
            .expect("a save")
            .pending,
        edited
    );
    end(controller, processor);
    let (mut controller, processor) = start(context, 0);
    trigger_controller(&mut controller, 0, trigger::EDIT_LONE, None);
    let gone = controller.deactivate(processor).expect("a deactivation");
    let mut plugin = gone.plugin;
    // VST 3 gives the plugin the value in a flush before it is deactivated.
    if context.format == Format::Vst3 {
        assert_eq!(gone.pending, []);
        assert_eq!(last_given(&mut plugin, id::GAIN), Some(0.125));
    } else {
        assert_eq!(gone.pending, edited);
    }
    close(plugin);
}

/// No block takes the value, so neither the plugin nor its saved bytes need hold it: the deactivation gives it back,
/// the app puts it in the state it saves, and after a restore and an activation it sets it.
fn survives_a_deactivation(context: &CaseContext<'_>) {
    let (mut controller, processor) = activate(context, load(context));
    refuse_flushes(context.format, &mut controller, 0);
    set(&mut controller, id::GAIN, 0.875);
    let mut gone = controller.deactivate(processor).expect("a deactivation");
    let mut state = gone.plugin.save(StatePurpose::Project).expect("a save");
    state.pending = gone.pending;
    close(gone.plugin);
    assert_eq!(state.pending, pairs(&[(id::GAIN, 0.875)]));

    let mut plugin = load(context);
    plugin
        .restore(&state, StatePurpose::Project)
        .expect("a restore");
    let (mut controller, mut processor) = activate(context, plugin);
    for &(id, value) in &state.pending {
        controller.set(id, value).expect("a value");
    }
    controller.wait_for_the_controller();
    run(&mut processor);
    let gain: Vec<f64> = given(&mut controller)
        .into_iter()
        .filter(|&(id, _)| id == id::GAIN)
        .map(|(_, value)| value)
        .collect();
    assert_eq!(gain, [spec::gain_as_given(context.format, 0.875)]);
    assert_value(&mut controller, id::GAIN, 0.875);
    end(controller, processor);
}

/// The `Gain` in a controller's saved part.
fn controllers_gain(state: &State) -> f64 {
    let part = state.controller.as_deref().expect("a controller's part");
    transcript::parse(part)
        .expect("the test plugin saves a transcript")
        .values[id::GAIN as usize]
}

/// A block that gave the plugin `Gain` at 0.875, with no take after it.
fn after_a_block(context: &CaseContext<'_>) -> (Controller, Processor<f32>) {
    let (controller, mut processor) = start(context, 0);
    crate::events::push_value(&mut processor, 5, id::GAIN, 0.875);
    run(&mut processor);
    (controller, processor)
}

fn told_at_deactivation(context: &CaseContext<'_>) {
    let (controller, processor) = after_a_block(context);
    let mut gone = controller.deactivate(processor).expect("a deactivation");
    let state = gone.plugin.save(StatePurpose::Project).expect("a save");
    assert_eq!(controllers_gain(&state), 0.875);
    close(gone.plugin);
}

fn told_at_save(context: &CaseContext<'_>) {
    let (mut controller, processor) = after_a_block(context);
    let state = controller.save(StatePurpose::Project).expect("a save");
    assert_eq!(controllers_gain(&state), 0.875);
    assert_eq!(told(&mut controller), [(id::GAIN, 0.875)]);
    end(controller, processor);
}

/// The controller changed `Gain` itself after the block, and the app has not taken that: the save holds the
/// controller's value, not the block's, and the next take still says that the values changed.
fn change_not_told_over(context: &CaseContext<'_>) {
    let (mut controller, processor) = after_a_block(context);
    trigger_controller(&mut controller, 0, trigger::VALUES, Some(0.25));
    let state = controller.save(StatePurpose::Project).expect("a save");
    assert_eq!(controllers_gain(&state), 0.25);
    assert_eq!(told(&mut controller), []);
    assert_eq!(
        controller.take_notices(),
        [Notice::ParamsChanged {
            values: true,
            info: false
        }]
    );
    assert_value(&mut controller, id::GAIN, 0.25);
    end(controller, processor);
}

fn read(plugin: &mut Plugin, param: u32) -> f64 {
    plugin
        .value(ParamId::new(param))
        .unwrap_or_else(|e| panic!("value {param}: {e}"))
        .get()
}

fn saved_pending(plugin: &mut Plugin) -> Vec<(u32, f64)> {
    let state = plugin.save(StatePurpose::Project).expect("save");
    state
        .pending
        .iter()
        .map(|(id, value)| (id.get(), value.get()))
        .collect()
}

/// `Gain` set to 0.75 and left pending, in a plugin that has taken `script`.
fn left_by_a_script(context: &CaseContext<'_>, script: u8) -> Plugin {
    let mut plugin = load(context);
    plugin
        .restore(&triggered(context.format, script), StatePurpose::Project)
        .expect("restore");
    let (mut controller, mut processor) = activate(context, plugin);
    run(&mut processor);
    let _ = controller.take_notices();
    set(&mut controller, id::GAIN, 0.75);
    controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"))
        .plugin
}

/// Activates `plugin`, runs a block, and asserts that `Gain` is `expected` with nothing pending.
fn plays(context: &CaseContext<'_>, plugin: Plugin, expected: f64) {
    let (mut controller, mut processor) = activate(context, plugin);
    controller.wait_for_the_controller();
    run(&mut processor);
    assert_value(&mut controller, id::GAIN, expected);
    let state = controller.save(StatePurpose::Project).expect("save");
    assert_eq!(state.pending, []);
    end(controller, processor);
}

/// The plugin sets `Gain` to 0.25 itself and says its values changed, after 0.75 was left pending:
/// every read has 0.25 from then on, with no take before it.
fn inactive_values_change(context: &CaseContext<'_>) {
    let mut plugin = left_by_a_script(context, trigger::VALUES_AT_TRACK);
    plugin
        .set_track(&Default::default())
        .expect("set the track");
    assert_eq!(read(&mut plugin, id::GAIN), 0.25);
    assert_eq!(saved_pending(&mut plugin), []);
    let _ = plugin.take_notices();
    assert_eq!(read(&mut plugin, id::GAIN), 0.25);
    plays(context, plugin, 0.25);
}

/// As [`inactive_values_change`], but the plugin says so from the flush it asked for.
fn flushed_values_change(context: &CaseContext<'_>) {
    let mut plugin = left_by_a_script(context, trigger::VALUES_AT_FLUSH);
    plugin
        .set_track(&Default::default())
        .expect("set the track");
    assert_eq!(read(&mut plugin, id::GAIN), 0.25);
    assert_eq!(saved_pending(&mut plugin), []);
    plays(context, plugin, 0.25);
}

/// The plugin asks for the flush while active, and the deactivation runs it, with 0.75 left pending.
fn values_change_at_a_deactivation(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    plugin
        .restore(
            &triggered(context.format, trigger::VALUES_AT_FLUSH),
            StatePurpose::Project,
        )
        .expect("restore");
    let (mut controller, mut processor) = activate(context, plugin);
    run(&mut processor);
    let _ = controller.take_notices();
    set(&mut controller, id::GAIN, 0.75);
    controller
        .set_track(&Default::default())
        .expect("set the track");
    let deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    // Setting the pending values again is to do no harm.
    assert_eq!(deactivated.pending, []);
    let mut plugin = deactivated.plugin;
    assert_eq!(read(&mut plugin, id::GAIN), 0.25);
    assert_eq!(saved_pending(&mut plugin), []);
    plays(context, plugin, 0.25);
}

/// As [`values_change_at_a_deactivation`], with an edit of `Gain` in the flush, which replaces 0.75 alone.
fn edit_at_a_deactivation(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = activate(context, load(context));
    run(&mut processor);
    let _ = controller.take_notices();
    // Asks for a flush, and then the values the flush's edit comes after.
    trigger_controller(&mut controller, 0, trigger::EDIT_AT_FLUSH, None);
    set(&mut controller, id::GAIN, 0.75);
    set(&mut controller, id::MODE, 0.5);
    let deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    assert_eq!(deactivated.pending, pairs(&[(id::MODE, 0.5)]));
    let mut plugin = deactivated.plugin;
    assert_eq!(saved_pending(&mut plugin), [(id::MODE, 0.5)]);
    close(plugin);
}

fn flushed_values_change_in_a_restore(context: &CaseContext<'_>) {
    restore_over_the_loads_edit(context, trigger::VALUES_AT_FLUSH);
}

fn notices_over_a_refused_activation(context: &CaseContext<'_>) {
    let mut values = STATE_VALUES;
    values[id::SCRIPT as usize] = f64::from(trigger::DIRTY) / 255.0;
    let state = State::new(bytes(context.format, blob(script::REFUSE_ACTIVATE, values)));
    let mut plugin = load(context);
    plugin
        .restore(&state, StatePurpose::Project)
        .expect("restore");
    // The restore has taken the notice in.
    let failed = plugin
        .activate::<f32>(setup(layout(context, false)))
        .expect_err("the script refuses the activation");
    let (mut plugin, _) = failed.into_parts();
    let notices = plugin.take_notices();
    assert!(notices.contains(&Notice::StateDirty), "{notices:?}");
    close(plugin);
}

/// A restored state with `Gain` pending at 0.875, whose load makes the plugin edit `Gain`: the
/// pending value is the newer, in an active plugin and in an inactive one.
fn restore_over_the_loads_edit(context: &CaseContext<'_>, script: u8) {
    let mut state = triggered(context.format, script);
    state.pending = pairs(&[(id::GAIN, 0.875)]);
    let mut plugin = load(context);
    let refused = plugin
        .restore(&state, StatePurpose::Project)
        .expect("restore");
    assert!(refused.is_empty(), "{refused:?}");
    assert_eq!(read(&mut plugin, id::GAIN), 0.875);
    assert_eq!(saved_pending(&mut plugin), [(id::GAIN, 0.875)]);
    // No value the load said of `Gain` is the app's to apply over the pending one.
    let notices = plugin.take_notices();
    let is_value = |notice: &Notice| {
        matches!(
            notice,
            Notice::Edit {
                kind: tutti_plugin_types::EditKind::Value(_),
                ..
            }
        )
    };
    assert!(!notices.iter().any(is_value), "{notices:?}");
    assert_eq!(read(&mut plugin, id::GAIN), 0.875);
    plays(context, plugin, 0.875);
}

fn edit_in_a_restore(context: &CaseContext<'_>) {
    restore_over_the_loads_edit(context, trigger::EDIT_LONE);
}

fn flushed_edit_in_a_restore(context: &CaseContext<'_>) {
    restore_over_the_loads_edit(context, trigger::EDIT_AT_FLUSH);
}

/// The plugin's user turns `Gain` to 0.125 after 0.75 was left pending.
fn inactive_edit(context: &CaseContext<'_>) {
    let mut plugin = left_by_a_script(context, trigger::EDIT_AT_TRACK);
    plugin
        .set_track(&Default::default())
        .expect("set the track");
    // VST 3: the test plugin edits from a thread of its own, 20 ms after.
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(read(&mut plugin, id::GAIN), 0.125);
    assert_eq!(saved_pending(&mut plugin), []);
    plays(context, plugin, 0.125);
}

fn pending_over_a_refused_activation(context: &CaseContext<'_>) {
    let mut state = State::new(bytes(
        context.format,
        blob(script::REFUSE_ACTIVATE, STATE_VALUES),
    ));
    state.pending = pairs(&[(id::GAIN, 0.25)]);
    let mut plugin = load(context);
    plugin
        .restore(&state, StatePurpose::Project)
        .expect("restore");
    let failed = plugin
        .activate::<f32>(setup(layout(context, false)))
        .expect_err("the script refuses the activation");
    let (mut plugin, _) = failed.into_parts();
    assert_eq!(read(&mut plugin, id::GAIN), 0.25);
    assert_eq!(saved_pending(&mut plugin), [(id::GAIN, 0.25)]);
    close(plugin);
}

fn pending_replaced_by_a_restore(context: &CaseContext<'_>) {
    let mut plugin = left_by_a_script(context, 0);
    let mut state = triggered(context.format, 0);
    state.pending = pairs(&[(id::MODE, 0.5)]);
    plugin
        .restore(&state, StatePurpose::Project)
        .expect("restore");
    assert_eq!(saved_pending(&mut plugin), [(id::MODE, 0.5)]);
    close(plugin);
}

fn pending_not_kept(context: &CaseContext<'_>) {
    const ABSENT: u32 = 999;
    let mut state = triggered(context.format, 0);
    state.pending = pairs(&[(id::METER, 0.5), (ABSENT, 0.5), (id::GAIN, 0.25)]);
    let mut plugin = load(context);
    let refused: Vec<_> = plugin
        .restore(&state, StatePurpose::Project)
        .expect("restore")
        .iter()
        .map(|(id, error)| (id.get(), error.kind()))
        .collect();
    assert_eq!(
        refused,
        [
            (id::METER, ErrorKind::Refused),
            (ABSENT, ErrorKind::NotFound)
        ]
    );
    assert_eq!(saved_pending(&mut plugin), [(id::GAIN, 0.25)]);
    close(plugin);
}

/// The controller takes no `Gain` above 0.5, which it says when the activation gives it the value.
fn kept_value_refused(context: &CaseContext<'_>) {
    let mut state = triggered(context.format, trigger::REFUSE_GAIN_SET);
    state.pending = pairs(&[(id::GAIN, 0.75)]);
    let mut plugin = load(context);
    // An edit made before the activation, whose notice the next restore keeps.
    plugin
        .restore(
            &triggered(context.format, trigger::EDIT_LONE),
            StatePurpose::Project,
        )
        .expect("restore");
    plugin
        .restore(&state, StatePurpose::Project)
        .expect("restore");
    let (mut controller, mut processor) = activate(context, plugin);
    controller.wait_for_the_controller();
    run(&mut processor);
    let refusal = Notice::SetRefused {
        id: ParamId::new(id::GAIN),
    };
    let notices = controller.take_notices();
    let at = |found: &dyn Fn(&Notice) -> bool| notices.iter().position(found);
    let edit = at(&|notice| matches!(notice, Notice::Edit { .. }));
    let refused = at(&|notice| *notice == refusal);
    assert!(edit.is_some() && edit < refused, "{notices:?}");
    end(controller, processor);
}
