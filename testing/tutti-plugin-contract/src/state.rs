//! The cases of the state: `Plugin::{save, restore}`, `Controller::{save, restore}` and what a deactivation gives back,
//! checked against the calls the witness records and the values it saves. A state the cases restore is written by the
//! cases themselves (`blob`), so what is expected of it is not what the witness answered.

use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, Ordering};

use tutti_plugin_host::{Controller, Plugin, Processor};
use tutti_plugin_types::{ErrorKind, Notice, ParamId, State};
use tutti_shared_plugin::transcript::{self, Kind, Saved};

use crate::cases::{
    Case, Ctx, close, controller_transcripts, cue_controller, cue_plugin, load, loads, transcripts,
};
use crate::events::{n, points, run, start, start_with};
use crate::process::{Audio, block_here, end, layout, main_signal, setup};
use crate::spec::{STATE_VALUES, cue, id, script};
use crate::{Format, spec};

pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        ("a_saved_state_restores_into_a_second_plugin", inactive),
        ("a_saved_state_restores_into_a_second_active_plugin", active),
        (
            "an_unapplied_value_is_saved_beside_the_bytes_and_given_in_the_next_block",
            unapplied_saved,
        ),
        (
            "after_an_inactive_restore_the_app_sets_the_unapplied_values",
            unapplied_after_activation,
        ),
        (
            "a_value_set_with_no_block_survives_deactivate_save_and_restore",
            survives_a_deactivation,
        ),
        (
            "a_value_set_before_a_restore_is_not_given_after_it",
            set_before,
        ),
        (
            "a_value_waiting_for_room_is_not_given_after_a_restore",
            waiting_before,
        ),
        (
            "an_unapplied_value_the_plugin_cannot_take_is_returned",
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
        (
            "a_deactivation_gives_back_what_the_plugin_has_not_taken",
            deactivated,
        ),
    ];
    list.extend(format_cases(format));
    list
}

fn format_cases(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        #[cfg(feature = "clap")]
        Format::Clap => vec![
            ("a_controllers_part_is_invalid_input", a_part_too_many),
            ("a_plugin_with_no_state_cannot_be_saved", no_extension),
        ],
        #[cfg(feature = "vst3")]
        Format::Vst3 => vec![
            (
                "a_single_component_plugin_has_no_controllers_part",
                single_component,
            ),
            ("a_part_not_implemented_is_empty", not_implemented),
            ("a_refused_controller_part_is_named", refused_controller),
            (
                "an_earlier_blocks_value_is_not_told_after_a_restore",
                earlier_block,
            ),
            (
                "the_point_before_a_change_after_a_restore_is_the_restored_value",
                point_before,
            ),
            (
                "an_edit_not_yet_read_is_the_states_to_replace",
                edit_before_restore,
            ),
            ("an_edit_not_yet_read_is_unapplied", edit_unapplied),
            (
                "a_blocks_value_is_the_controllers_at_a_deactivation",
                told_at_deactivation,
            ),
            (
                "a_blocks_value_is_in_the_controllers_part_of_a_save",
                told_at_save,
            ),
            (
                "a_values_change_not_taken_is_not_told_over_at_a_save",
                change_not_told_over,
            ),
        ],
    }
}

/// The witness's own state with the script `word`, the values `values` and nothing else.
fn blob(word: u32, values: [f64; 6]) -> Vec<u8> {
    transcript::encode(&Saved {
        word,
        values,
        ..Saved::default()
    })
}

fn saved(word: u32) -> State {
    State::new(blob(word, STATE_VALUES))
}

/// [`STATE_VALUES`] with `Gain` at `gain`.
#[cfg(feature = "vst3")]
fn with_gain(gain: f64) -> State {
    let mut values = STATE_VALUES;
    values[id::GAIN as usize] = gain;
    State::new(blob(0, values))
}

/// The state that carries the cue `cue`, which the witness tells its host as it takes it.
fn cued(cue: u8) -> State {
    let mut values = STATE_VALUES;
    values[id::SCRIPT as usize] = f64::from(cue) / 255.0;
    State::new(blob(0, values))
}

fn pairs(values: &[(u32, f64)]) -> Vec<(ParamId, tutti_units::Normalized)> {
    values
        .iter()
        .map(|&(id, value)| (ParamId::new(id), n(value)))
        .collect()
}

fn unapplied(controller: &Controller) -> Vec<(u32, f64)> {
    controller
        .unapplied()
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
        .restore(state)
        .unwrap_or_else(|e| panic!("restore: {e}"));
    assert!(refused.is_empty(), "{refused:?}");
}

fn activate(ctx: &Ctx<'_>, plugin: Plugin) -> (Controller, Processor<f32>) {
    plugin
        .activate::<f32>(setup(layout(ctx, false)))
        .unwrap_or_else(|e| panic!("the witness does not activate: {e:?}"))
}

/// The parameters the processor was given, with their values.
fn given(controller: &mut Controller) -> Vec<(u32, f64)> {
    points(controller)
        .into_iter()
        .map(|(id, value, _)| (id, value))
        .collect()
}

/// The component's (or CLAP's one object's) script word and values as it saves them now.
fn has(state: &State) -> (u32, [f64; 6]) {
    let saved = transcript::parse(&state.component).expect("the witness saves a transcript");
    (saved.word, saved.values)
}

/// `Gain`'s default, -6 dB of -12..=0, normalized.
const DEFAULT_GAIN: f64 = 0.5;

/// What the plugin was given of a restore of `state`: VST 3's controller is shown the component's bytes and then given
/// its own, each read from its start (the record's `id` is the bytes read), after the component's bytes it was shown
/// when it was created; a VST 3 component and CLAP's one object are given one state.
#[track_caller]
fn assert_restored(ctx: &Ctx<'_>, transcripts: &[Saved], state: &State) {
    let calls = |saved: &Saved| -> Vec<(Kind, usize)> {
        saved
            .records
            .iter()
            .filter(|r| matches!(r.kind, Kind::Restore | Kind::ComponentState))
            .map(|r| (r.kind, r.id as usize))
            .collect()
    };
    let component = state.component.len();
    assert_eq!(calls(&transcripts[0]), [(Kind::Restore, component)]);
    match ctx.format {
        #[cfg(feature = "clap")]
        Format::Clap => assert!(state.controller.is_none()),
        #[cfg(feature = "vst3")]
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

fn inactive(ctx: &Ctx<'_>) {
    let mut first = load(ctx);
    first.restore(&saved(script::LEVEL)).expect("a restore");
    let state = first.save().expect("a save");
    assert_eq!(has(&state), (script::LEVEL, STATE_VALUES));
    assert_eq!(state.unapplied, []);
    let mut second = load(ctx);
    second.restore(&state).expect("a restore");
    let records = transcripts(&mut second);
    assert_restored(ctx, &records, &state);
    for object in &records {
        assert_eq!((object.word, object.values), (script::LEVEL, STATE_VALUES));
    }
    close(first);
    close(second);
}

fn active(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    plugin.restore(&saved(script::LEVEL)).expect("a restore");
    let (mut first, first_processor) = activate(ctx, plugin);
    let state = first.save().expect("a save");
    assert_eq!(has(&state), (script::LEVEL, STATE_VALUES));
    assert_eq!(state.unapplied, []);
    let (mut second, mut processor) = activate(ctx, load(ctx));
    restore(&mut second, &state);
    assert_restored(ctx, &controller_transcripts(&mut second), &state);
    for param in [id::GAIN, id::MODE] {
        assert_value(&mut second, param, STATE_VALUES[param as usize]);
    }
    let tone = spec::read_tone(ctx.format, STATE_VALUES[id::TONE as usize]);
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

fn unapplied_saved(ctx: &Ctx<'_>) {
    let (mut first, first_processor) = start(ctx, 0);
    set(&mut first, id::GAIN, 0.25);
    let state = first.save().expect("a save");
    assert_eq!(state.unapplied, pairs(&[(id::GAIN, 0.25)]));
    assert_eq!(has(&state).1[id::GAIN as usize], DEFAULT_GAIN);
    let (mut second, mut processor) = start(ctx, 0);
    restore(&mut second, &state);
    let component = &controller_transcripts(&mut second)[0];
    assert_eq!(component.values[id::GAIN as usize], DEFAULT_GAIN);
    assert_eq!(unapplied(&second), [(id::GAIN, 0.25)]);
    assert_value(&mut second, id::GAIN, 0.25);
    run(&mut processor);
    assert_eq!(
        given(&mut second),
        [(id::GAIN, spec::sent(ctx.format, id::GAIN, 0.25))]
    );
    assert_eq!(unapplied(&second), []);
    end(first, first_processor);
    end(second, processor);
}

fn unapplied_after_activation(ctx: &Ctx<'_>) {
    let (mut first, first_processor) = start(ctx, 0);
    set(&mut first, id::GAIN, 0.25);
    let state = first.save().expect("a save");
    let mut plugin = load(ctx);
    plugin.restore(&state).expect("a restore");
    assert_eq!(
        transcripts(&mut plugin)[0].values[id::GAIN as usize],
        DEFAULT_GAIN
    );
    let (mut second, mut processor) = activate(ctx, plugin);
    for &(param, value) in &state.unapplied {
        second.set(param, value).expect("a value");
    }
    run(&mut processor);
    assert_eq!(
        given(&mut second),
        [(id::GAIN, spec::sent(ctx.format, id::GAIN, 0.25))]
    );
    end(first, first_processor);
    end(second, processor);
}

fn set_before(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start(ctx, 0);
    set(&mut controller, id::GAIN, 0.875);
    restore(&mut controller, &saved(0));
    assert_eq!(unapplied(&controller), []);
    assert_value(&mut controller, id::GAIN, 0.25);
    run(&mut processor);
    assert_eq!(given(&mut controller), []);
    assert_value(&mut controller, id::GAIN, 0.25);
    end(controller, processor);
}

/// With room for one value a block, the processor has swept `Mode`'s and not given it when the state comes. The blocks,
/// the first after the restore among them, run inside `assert_no_alloc`.
fn waiting_before(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start_with(ctx, 0, |setup| {
        setup.capacity.points = NonZeroU32::new(1).expect("one");
    });
    set(&mut controller, id::GAIN, 0.875);
    set(&mut controller, id::MODE, 1.0);
    run(&mut processor);
    restore(&mut controller, &saved(0));
    assert_eq!(unapplied(&controller), []);
    run(&mut processor);
    run(&mut processor);
    assert_eq!(
        given(&mut controller),
        [(id::GAIN, spec::sent(ctx.format, id::GAIN, 0.875))]
    );
    assert_value(&mut controller, id::MODE, 2.0 / 3.0);
    end(controller, processor);
}

fn returned(ctx: &Ctx<'_>) {
    let (mut controller, processor) = start(ctx, 0);
    let mut state = saved(0);
    state.unapplied = pairs(&[(99, 0.5), (id::METER, 0.5), (id::GAIN, 0.125)]);
    let refused = controller.restore(&state).expect("a restore");
    let refused: Vec<(u32, ErrorKind)> = refused.iter().map(|(p, e)| (p.get(), e.kind())).collect();
    assert_eq!(
        refused,
        [(99, ErrorKind::NotFound), (id::METER, ErrorKind::Refused)]
    );
    assert_eq!(unapplied(&controller), [(id::GAIN, 0.125)]);
    end(controller, processor);
}

/// An audio thread runs a bounded number of blocks, with room for one value each, while the main thread sets values
/// and restores. Every block runs, and once it has stopped a restore still ends at its own values.
fn while_blocks_run(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start_with(ctx, 0, |setup| {
        setup.capacity.points = NonZeroU32::new(1).expect("one");
    });
    let mut state = saved(0);
    state.unapplied = pairs(&[(id::TONE, 0.125)]);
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
    assert_eq!(unapplied(&controller), []);
    assert_value(&mut controller, id::GAIN, 0.25);
    assert_value(&mut controller, id::MODE, 2.0 / 3.0);
    assert_value(&mut controller, id::TONE, 0.125);
    end(controller, processor);
}

fn dirty(ctx: &Ctx<'_>) {
    let (mut controller, processor) = start(ctx, 0);
    let _ = controller.take_notices();
    restore(&mut controller, &saved(0));
    assert_eq!(controller.take_notices(), [], "a restore raises none");
    restore(&mut controller, &cued(cue::DIRTY));
    assert_eq!(controller.take_notices(), [Notice::StateDirty]);
    end(controller, processor);
    let mut plugin = load(ctx);
    plugin.restore(&cued(cue::DIRTY)).expect("a restore");
    let (mut controller, processor) = activate(ctx, plugin);
    assert!(controller.take_notices().contains(&Notice::StateDirty));
    end(controller, processor);
}

fn empty(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    let before = loads(&transcripts(&mut plugin));
    plugin
        .restore(&State::default())
        .expect("nothing to restore");
    assert_eq!(loads(&transcripts(&mut plugin)), before);
    let (mut controller, processor) = activate(ctx, plugin);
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
        #[cfg(feature = "clap")]
        Format::Clap => "plugin's state",
        #[cfg(feature = "vst3")]
        Format::Vst3 => "component's state",
    }
}

fn refused_save(ctx: &Ctx<'_>) {
    let names = first_part(ctx.format);
    let mut plugin = load(ctx);
    cue_plugin(&mut plugin, 0, cue::REFUSE_SAVE);
    let result = plugin.save().map(drop);
    assert!(
        result
            .as_ref()
            .is_err_and(|e| e.reason().starts_with("save: "))
    );
    assert_error(result, ErrorKind::Refused, names);
    let (mut controller, processor) = activate(ctx, plugin);
    assert_error(controller.save().map(drop), ErrorKind::Refused, names);
    end(controller, processor);
}

/// The plugin refuses the load: the value waiting before it still is, and nothing of the state's unapplied is set. VST
/// 3's controller is not shown a state its component refused.
fn refused_restore(ctx: &Ctx<'_>) {
    let names = first_part(ctx.format);
    let mut state = saved(0);
    state.unapplied = pairs(&[(id::MODE, 1.0)]);
    let mut plugin = load(ctx);
    cue_plugin(&mut plugin, 0, cue::REFUSE_LOAD);
    let before = loads(&transcripts(&mut plugin));
    let result = plugin.restore(&state);
    assert!(
        result
            .as_ref()
            .is_err_and(|e| e.reason().starts_with("restore: "))
    );
    assert_error(result, ErrorKind::Refused, names);
    assert_eq!(loads(&transcripts(&mut plugin)), before);
    close(plugin);

    let (mut controller, mut processor) = start(ctx, 0);
    cue_controller(&mut controller, 0, cue::REFUSE_LOAD, None);
    set(&mut controller, id::GAIN, 0.875);
    assert_error(controller.restore(&state), ErrorKind::Refused, names);
    assert_eq!(unapplied(&controller), [(id::GAIN, 0.875)]);
    run(&mut processor);
    assert_eq!(
        given(&mut controller),
        [(id::GAIN, spec::sent(ctx.format, id::GAIN, 0.875))]
    );
    end(controller, processor);
}

fn ends_early(ctx: &Ctx<'_>) {
    let mut state = saved(0);
    state.component.pop();
    let mut plugin = load(ctx);
    assert_error(
        plugin.restore(&state),
        ErrorKind::Refused,
        first_part(ctx.format),
    );
    close(plugin);
}

fn deactivated(ctx: &Ctx<'_>) {
    let wanted = pairs(&[(id::GAIN, 0.25), (id::MODE, 1.0)]);
    let (mut controller, processor) = start(ctx, 0);
    set(&mut controller, id::MODE, 1.0);
    set(&mut controller, id::GAIN, 0.25);
    let gone = controller.deactivate(processor).expect("a deactivation");
    assert_eq!(gone.unapplied, wanted);
    close(gone.plugin);

    // Swept by a block that had room for one.
    let (mut controller, mut processor) = start_with(ctx, 0, |setup| {
        setup.capacity.points = NonZeroU32::new(1).expect("one");
    });
    set(&mut controller, id::GAIN, 0.25);
    set(&mut controller, id::MODE, 1.0);
    run(&mut processor);
    let gone = controller.deactivate(processor).expect("a deactivation");
    assert_eq!(gone.unapplied, wanted);
    close(gone.plugin);

    let (mut controller, mut processor) = start(ctx, 0);
    set(&mut controller, id::GAIN, 0.25);
    run(&mut processor);
    let gone = controller.deactivate(processor).expect("a deactivation");
    assert_eq!(gone.unapplied, []);
    close(gone.plugin);
}

/// A CLAP plugin has one state: a controller's part is refused before the plugin is called, and a waiting value stays.
#[cfg(feature = "clap")]
fn a_part_too_many(ctx: &Ctx<'_>) {
    let mut state = saved(0);
    state.controller = Some(Vec::new());
    let mut plugin = load(ctx);
    let before = loads(&transcripts(&mut plugin));
    assert_error(
        plugin.restore(&state),
        ErrorKind::InvalidInput,
        "controller",
    );
    assert_eq!(loads(&transcripts(&mut plugin)), before);
    let (mut controller, processor) = activate(ctx, plugin);
    set(&mut controller, id::GAIN, 0.875);
    assert_error(
        controller.restore(&state),
        ErrorKind::InvalidInput,
        "controller",
    );
    assert_eq!(unapplied(&controller), [(id::GAIN, 0.875)]);
    assert_eq!(loads(&controller_transcripts(&mut controller)), before);
    end(controller, processor);
}

/// Without `clap.state` a save is `Unsupported`, and so is a restore of anything but an empty state.
#[cfg(feature = "clap")]
fn no_extension(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    cue_plugin(&mut plugin, 0, cue::NO_STATE_EXTENSION);
    assert_error(
        plugin.save().map(drop),
        ErrorKind::Unsupported,
        "clap.state",
    );
    assert_error(
        plugin.restore(&saved(0)),
        ErrorKind::Unsupported,
        "clap.state",
    );
    plugin
        .restore(&State::default())
        .expect("nothing to restore");
    let (mut controller, processor) = activate(ctx, plugin);
    assert_error(
        controller.save().map(drop),
        ErrorKind::Unsupported,
        "clap.state",
    );
    set(&mut controller, id::GAIN, 0.875);
    assert_error(
        controller.restore(&saved(0)),
        ErrorKind::Unsupported,
        "clap.state",
    );
    assert_eq!(unapplied(&controller), [(id::GAIN, 0.875)]);
    restore(&mut controller, &State::default());
    assert_eq!(unapplied(&controller), []);
    end(controller, processor);
}

/// The VST 3 test plugin's instrument is its own edit controller. Its state is its gain's four bytes.
#[cfg(feature = "vst3")]
fn single_component(ctx: &Ctx<'_>) {
    use tutti_plugin_db::{ClassUid, PluginId};

    let path = crate::rig::single_component(ctx.rig);
    let class = PluginId::Vst3(ClassUid::from(spec::SINGLE_COMPONENT));
    let mut plugin = crate::cases::try_load(ctx, &path, &class, None).expect("the instrument");
    let state = plugin.save().expect("a save");
    assert_eq!((state.component.len(), &state.controller), (4, &None));
    let mut other = State::new(0.25_f32.to_le_bytes().to_vec());
    other.controller = Some(Vec::new());
    assert_error(
        plugin.restore(&other),
        ErrorKind::InvalidInput,
        "controller",
    );
    assert_eq!(plugin.save().expect("a save"), state, "not called");
    other.controller = None;
    plugin.restore(&other).expect("a restore");
    assert_eq!(plugin.save().expect("a save").component, other.component);
    close(plugin);
}

/// A state of both parts whose component's carries the cue `cue`, so that the objects it reaches keep it.
#[cfg(feature = "vst3")]
fn both(cue: u8) -> State {
    let mut state = cued(cue);
    state.controller = Some(blob(0, STATE_VALUES));
    state
}

/// The components' and controllers' loads of one restore, `[component, controller]`, since `before`.
#[cfg(feature = "vst3")]
fn loads_since(plugin: &mut Plugin, before: &[usize]) -> Vec<usize> {
    loads(&transcripts(plugin))
        .iter()
        .zip(before)
        .map(|(now, before)| now - before)
        .collect()
}

#[cfg(feature = "vst3")]
fn not_implemented(ctx: &Ctx<'_>) {
    // A component with no state saves nothing, and its `setState` records nothing; the controller is still shown the
    // bytes and given its own.
    let mut plugin = load(ctx);
    cue_plugin(&mut plugin, 0, cue::NO_COMPONENT_STATE);
    let state = plugin.save().expect("not implemented is no error");
    assert_eq!(state.component, Vec::<u8>::new());
    assert!(state.controller.is_some_and(|own| !own.is_empty()));
    let (mut controller, processor) = activate(ctx, plugin);
    restore(&mut controller, &both(cue::NO_COMPONENT_STATE));
    end(controller, processor);

    let mut plugin = load(ctx);
    cue_plugin(&mut plugin, 0, cue::NO_CONTROLLER_STATE);
    let state = plugin.save().expect("not implemented is no error");
    assert_eq!(state.controller, Some(Vec::new()));
    assert!(!state.component.is_empty());
    plugin
        .restore(&both(cue::NO_CONTROLLER_STATE))
        .expect("not implemented is no error");
    // The cue came with the state, so the controller's `setState` is still not implemented.
    assert_eq!(plugin.save().expect("a save").controller, Some(Vec::new()));
    close(plugin);
}

#[cfg(feature = "vst3")]
fn refused_controller(ctx: &Ctx<'_>) {
    let mut plugin = load(ctx);
    cue_plugin(&mut plugin, 0, cue::REFUSE_CONTROLLER_SAVE);
    assert_error(
        plugin.save().map(drop),
        ErrorKind::Refused,
        "controller's state",
    );
    close(plugin);

    let state = both(cue::REFUSE_CONTROLLER_LOAD);
    let mut plugin = load(ctx);
    let before = loads(&transcripts(&mut plugin));
    assert_error(
        plugin.restore(&state),
        ErrorKind::Refused,
        "controller's state",
    );
    // The component's part was loaded before it.
    assert_eq!(loads_since(&mut plugin, &before), [1, 1]);
    let (mut controller, processor) = activate(ctx, plugin);
    set(&mut controller, id::GAIN, 0.875);
    assert_error(
        controller.restore(&state),
        ErrorKind::Refused,
        "controller's state",
    );
    assert_eq!(unapplied(&controller), [(id::GAIN, 0.875)]);
    let mut short = both(0);
    short.controller = Some(blob(0, STATE_VALUES)[1..].to_vec());
    assert_error(
        controller.restore(&short),
        ErrorKind::Refused,
        "controller's state",
    );
    end(controller, processor);
}

#[cfg(feature = "vst3")]
fn told(controller: &mut Controller) -> Vec<(u32, f64)> {
    controller_transcripts(controller)[1]
        .of(Kind::ControllerSet)
        .map(|r| (r.id, r.value))
        .collect()
}

#[cfg(feature = "vst3")]
fn earlier_block(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start(ctx, 0);
    crate::events::push_value(&mut processor, 5, id::GAIN, 0.125);
    run(&mut processor);
    restore(&mut controller, &with_gain(0.875));
    assert_eq!(controller.take_notices(), []);
    assert_eq!(told(&mut controller), []);
    assert_value(&mut controller, id::GAIN, 0.875);
    end(controller, processor);
}

#[cfg(feature = "vst3")]
fn point_before(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start(ctx, 0);
    restore(&mut controller, &with_gain(0.875));
    crate::events::push_value(&mut processor, 5, id::GAIN, 0.25);
    run(&mut processor);
    assert_eq!(
        points(&mut controller),
        [(id::GAIN, 0.875, 4), (id::GAIN, 0.25, 5)]
    );
    end(controller, processor);
}

/// The user moved `Gain` in the plugin's window before the restore: the notice is still returned, and the processor is
/// not given the value.
#[cfg(feature = "vst3")]
fn edit_before_restore(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start(ctx, 0);
    cue_controller(&mut controller, 0, cue::EDIT_LONE, None);
    restore(&mut controller, &saved(0));
    assert_eq!(unapplied(&controller), []);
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

#[cfg(feature = "vst3")]
fn edit_unapplied(ctx: &Ctx<'_>) {
    let edited = pairs(&[(id::GAIN, 0.125)]);
    let (mut controller, processor) = start(ctx, 0);
    cue_controller(&mut controller, 0, cue::EDIT_LONE, None);
    assert_eq!(controller.save().expect("a save").unapplied, edited);
    end(controller, processor);
    let (mut controller, processor) = start(ctx, 0);
    cue_controller(&mut controller, 0, cue::EDIT_LONE, None);
    let gone = controller.deactivate(processor).expect("a deactivation");
    assert_eq!(gone.unapplied, edited);
    close(gone.plugin);
}

/// No block takes the value, so neither the plugin nor its saved bytes need hold it: the deactivation gives it back,
/// the app puts it in the state it saves, and after a restore and an activation it sets it.
fn survives_a_deactivation(ctx: &Ctx<'_>) {
    let (mut controller, processor) = activate(ctx, load(ctx));
    set(&mut controller, id::GAIN, 0.875);
    let mut gone = controller.deactivate(processor).expect("a deactivation");
    let mut state = gone.plugin.save().expect("a save");
    state.unapplied = gone.unapplied;
    close(gone.plugin);
    assert_eq!(state.unapplied, pairs(&[(id::GAIN, 0.875)]));

    let mut plugin = load(ctx);
    plugin.restore(&state).expect("a restore");
    let (mut controller, mut processor) = activate(ctx, plugin);
    for &(id, value) in &state.unapplied {
        controller.set(id, value).expect("a value");
    }
    run(&mut processor);
    let gain: Vec<f64> = given(&mut controller)
        .into_iter()
        .filter(|&(id, _)| id == id::GAIN)
        .map(|(_, value)| value)
        .collect();
    assert_eq!(gain, [spec::gain_as_given(ctx.format, 0.875)]);
    assert_value(&mut controller, id::GAIN, 0.875);
    end(controller, processor);
}

/// The `Gain` in a controller's saved part.
#[cfg(feature = "vst3")]
fn controllers_gain(state: &State) -> f64 {
    let part = state.controller.as_deref().expect("a controller's part");
    transcript::parse(part)
        .expect("the witness saves a transcript")
        .values[id::GAIN as usize]
}

/// A block that gave the plugin `Gain` at 0.875, with no take after it.
#[cfg(feature = "vst3")]
fn after_a_block(ctx: &Ctx<'_>) -> (Controller, Processor<f32>) {
    let (controller, mut processor) = start(ctx, 0);
    crate::events::push_value(&mut processor, 5, id::GAIN, 0.875);
    run(&mut processor);
    (controller, processor)
}

#[cfg(feature = "vst3")]
fn told_at_deactivation(ctx: &Ctx<'_>) {
    let (controller, processor) = after_a_block(ctx);
    let mut gone = controller.deactivate(processor).expect("a deactivation");
    let state = gone.plugin.save().expect("a save");
    assert_eq!(controllers_gain(&state), 0.875);
    close(gone.plugin);
}

#[cfg(feature = "vst3")]
fn told_at_save(ctx: &Ctx<'_>) {
    let (mut controller, processor) = after_a_block(ctx);
    let state = controller.save().expect("a save");
    assert_eq!(controllers_gain(&state), 0.875);
    assert_eq!(told(&mut controller), [(id::GAIN, 0.875)]);
    end(controller, processor);
}

/// The controller changed `Gain` itself after the block, and the app has not taken that: the save holds the
/// controller's value, not the block's, and the next take still says that the values changed.
#[cfg(feature = "vst3")]
fn change_not_told_over(ctx: &Ctx<'_>) {
    let (mut controller, processor) = after_a_block(ctx);
    cue_controller(&mut controller, 0, cue::VALUES, Some(0.25));
    let state = controller.save().expect("a save");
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
