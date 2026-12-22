//! The cases of the notices and the counts: `Controller::{take_notices, counts}` and the host's wake, over what the
//! witness's `Script` parameter makes it tell.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tutti_buffers::Float;
use tutti_plugin_host::{Controller, ControllerCounts, Plugin, Processor};
use tutti_plugin_types::{Notice, ParamId, RestartReasons};
use tutti_shared_plugin::transcript::Kind;
use tutti_units::{Latency, Losses, Normalized, Samples, Tail};

#[cfg(feature = "clap")]
use crate::cases::transcripts;
use crate::cases::{
    Case, Ctx, controller_transcripts, cue_controller, cue_plugin, deactivate, try_load,
};
use crate::process::{Audio, block, end, layout, main_signal, records, setup};
use crate::spec::{cue, id, script};
use crate::{Format, spec};

const FRAMES: usize = 64;

/// The cases of the notices.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        ("a_fresh_activation_has_no_notices", nothing_to_take),
        ("each_call_of_the_plugin_is_its_notice", each_call),
        ("notices_come_once_and_in_order", in_order),
        ("two_raises_are_one_notice", twice),
        ("a_latency_change_waits_for_a_restart", a_restart),
        ("a_tail_change_is_told", a_tail_change),
        (
            "notices_before_activation_are_satisfied_by_it_or_kept",
            before_activation,
        ),
        ("notices_during_activation_are_not_lost", during_activation),
        ("an_inactive_plugins_notices_are_taken", inactive),
        ("deactivation_returns_the_notices_not_taken", not_taken),
        ("a_values_change_and_a_waiting_value", waiting_values),
        ("the_wake_runs_once_between_takes", the_wake),
        ("a_call_from_the_wrong_thread_is_counted", wrong_thread),
        ("commands_the_queue_cannot_take_are_counted", flood),
    ];
    list.extend(format_cases(format));
    list
}

fn format_cases(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        // Only CLAP has a main-thread callback, and only from its processor can the witness tell its host anything.
        #[cfg(feature = "clap")]
        Format::Clap => vec![
            ("a_callback_runs_in_the_take", a_callback),
            (
                "a_callback_asked_again_runs_at_the_next_take",
                a_callback_again,
            ),
            (
                "a_callback_runs_in_an_inactive_plugins_take",
                a_callback_inactive,
            ),
            (
                "a_callback_asked_for_and_not_run_outlives_the_activation",
                a_callback_after_deactivation,
            ),
            (
                "a_callback_asked_before_activation_runs_at_the_first_take",
                a_callback_before_activation,
            ),
            ("notices_raised_in_a_block_are_taken", raised_in_a_block),
            (
                "ports_said_changed_by_a_layout_request_are_satisfied",
                a_layout_request,
            ),
        ],
        #[cfg(feature = "vst3")]
        Format::Vst3 => vec![],
    }
}

fn start(ctx: &Ctx<'_>) -> (Controller, Processor<f32>) {
    activate(ctx, crate::cases::load(ctx))
}

fn activate<F: Float>(ctx: &Ctx<'_>, plugin: Plugin) -> (Controller, Processor<F>) {
    plugin
        .activate::<F>(setup(layout(ctx, false)))
        .unwrap_or_else(|e| panic!("the witness does not activate: {e:?}"))
}

fn run(processor: &mut Processor<f32>) {
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(processor, FRAMES, None, &inputs, &mut outputs).expect("a block");
}

/// The witness tells what `cue` names, on the main thread.
fn tell(controller: &mut Controller, cue: u8) {
    cue_controller(controller, 0, cue, None);
}

/// How often the witness's `on_main_thread` has run.
fn main_thread_calls(controller: &mut Controller) -> usize {
    records(&controller_transcripts(controller)[0], Kind::MainThread).len()
}

fn restart(reasons: RestartReasons) -> Notice {
    Notice::Restart(reasons)
}

fn params(values: bool, info: bool) -> Notice {
    Notice::ParamsChanged { values, info }
}

fn finite(frames: usize) -> Tail {
    Tail::Finite(Samples::new(frames))
}

/// What each cue is told as: the header's calls of the two formats, one notice each.
fn expected(format: Format, told: u8) -> Vec<Notice> {
    let clap = match format {
        #[cfg(feature = "clap")]
        Format::Clap => true,
        #[cfg(feature = "vst3")]
        Format::Vst3 => false,
    };
    let only = |here: bool, notice: Notice| if here { vec![notice] } else { vec![] };
    match told {
        cue::RESTART => vec![restart(RestartReasons::empty())],
        cue::LATENCY => vec![restart(RestartReasons::LATENCY)],
        cue::AUDIO_PORTS | cue::NOTE_PORTS => vec![restart(RestartReasons::PORTS)],
        cue::RELOAD => only(!clap, restart(RestartReasons::RELOAD)),
        cue::AUDIO_NAMES | cue::NOTE_NAMES => vec![Notice::PortsRenamed],
        cue::VALUES => vec![params(true, false)],
        cue::TEXT | cue::INFO | cue::ALL_PARAMS => vec![params(false, true)],
        cue::TAIL => only(clap, Notice::TailChanged(finite(spec::DEFAULT_TAIL))),
        cue::DIRTY => vec![Notice::StateDirty],
        cue::PROCESS => only(clap, Notice::ProcessRequested),
        cue::CALLBACK => only(clap, Notice::StateDirty),
        other => panic!("no expectation of the cue {other}"),
    }
}

/// An activation leaves nothing to take, and a take that finds nothing runs no main-thread call.
fn nothing_to_take(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start(ctx);
    assert_eq!(controller.take_notices(), []);
    run(&mut processor);
    assert_eq!(controller.take_notices(), []);
    assert_eq!(main_thread_calls(&mut controller), 0);
    assert_eq!(controller.counts(), ControllerCounts::default());
    end(controller, processor);
}

/// Every restart, rescan, state and process call, one at a time; a second take is empty.
fn each_call(ctx: &Ctx<'_>) {
    let (mut controller, processor) = start(ctx);
    for told in cue::RESTART..=cue::CALLBACK {
        tell(&mut controller, told);
        assert_eq!(
            controller.take_notices(),
            expected(ctx.format, told),
            "cue {told}"
        );
        assert_eq!(controller.take_notices(), [], "after cue {told}");
    }
    assert_eq!(controller.counts(), ControllerCounts::default());
    end(controller, processor);
}

/// Everything at once, raised last first: one of each, in the order the layer documents.
fn in_order(ctx: &Ctx<'_>) {
    let (mut controller, processor) = start(ctx);
    cue_controller(
        &mut controller,
        script::PAST_CAP_TAIL,
        cue::EVERYTHING,
        None,
    );
    let tail = Notice::TailChanged(finite(spec::PAST_CAP_TAIL));
    let expected = match ctx.format {
        #[cfg(feature = "clap")]
        Format::Clap => vec![
            restart(RestartReasons::PORTS | RestartReasons::LATENCY),
            params(true, true),
            Notice::PortsRenamed,
            tail,
            Notice::StateDirty,
            Notice::ProcessRequested,
        ],
        #[cfg(feature = "vst3")]
        Format::Vst3 => vec![
            restart(RestartReasons::all()),
            params(true, true),
            Notice::PortsRenamed,
            tail,
            Notice::StateDirty,
        ],
    };
    assert_eq!(controller.take_notices(), expected);
    assert_eq!(controller.take_notices(), []);
    end(controller, processor);
}

fn twice(ctx: &Ctx<'_>) {
    let (mut controller, processor) = start(ctx);
    tell(&mut controller, cue::TWICE);
    tell(&mut controller, cue::TWICE);
    assert_eq!(
        controller.take_notices(),
        [params(true, false), Notice::StateDirty]
    );
    end(controller, processor);
}

/// The activation keeps the latency it read; the next one reads the new one, and nothing is told again.
fn a_restart(ctx: &Ctx<'_>) {
    let (mut controller, processor) = start(ctx);
    cue_controller(&mut controller, script::DELAY, cue::LATENCY, None);
    assert_eq!(
        controller.take_notices(),
        [restart(RestartReasons::LATENCY)]
    );
    assert_eq!(controller.activation().latency(), Latency::ZERO);
    let (mut controller, processor) = activate::<f32>(ctx, deactivate(controller, processor));
    assert_eq!(
        controller.activation().latency(),
        Latency::new(Samples::new(spec::LATENCY as usize)).expect("a latency")
    );
    assert_eq!(controller.take_notices(), []);
    end(controller, processor);
}

/// CLAP says its tail changed; a VST 3 tail is read at each take and compared with the last.
fn a_tail_change(ctx: &Ctx<'_>) {
    let (mut controller, processor) = start(ctx);
    let told = match ctx.format {
        #[cfg(feature = "clap")]
        Format::Clap => cue::TAIL,
        #[cfg(feature = "vst3")]
        Format::Vst3 => 0,
    };
    cue_controller(&mut controller, script::PAST_CAP_TAIL, told, None);
    assert_eq!(
        controller.take_notices(),
        [Notice::TailChanged(finite(spec::PAST_CAP_TAIL))]
    );
    assert_eq!(
        controller.activation().tail(),
        finite(spec::DEFAULT_TAIL),
        "the activation keeps what it read"
    );
    assert_eq!(controller.take_notices(), []);
    cue_controller(&mut controller, 0, told, None);
    assert_eq!(
        controller.take_notices(),
        [Notice::TailChanged(finite(spec::DEFAULT_TAIL))]
    );
    end(controller, processor);
}

/// An inactive plugin tells everything: the first take holds what no activation reads.
fn before_activation(ctx: &Ctx<'_>) {
    let mut plugin = crate::cases::load(ctx);
    cue_plugin(&mut plugin, 0, cue::EVERYTHING);
    let (mut controller, processor) = activate::<f32>(ctx, plugin);
    let expected = match ctx.format {
        #[cfg(feature = "clap")]
        Format::Clap => vec![Notice::StateDirty, Notice::ProcessRequested],
        #[cfg(feature = "vst3")]
        Format::Vst3 => vec![restart(RestartReasons::RELOAD), Notice::StateDirty],
    };
    assert_eq!(controller.take_notices(), expected);
    assert_eq!(controller.take_notices(), []);
    end(controller, processor);
}

/// A plugin that tells while it is activated: the latency (and CLAP's tail) are read after, so are not told again; a
/// restart, a values change and a changed state are.
fn during_activation(ctx: &Ctx<'_>) {
    let mut plugin = crate::cases::load(ctx);
    cue_plugin(&mut plugin, 0, cue::AT_ACTIVATION);
    let (mut controller, processor) = activate::<f32>(ctx, plugin);
    assert_eq!(
        controller.take_notices(),
        [
            restart(RestartReasons::empty()),
            params(true, false),
            Notice::StateDirty
        ]
    );
    end(controller, processor);
}

/// A value waits for a block while the plugin changes its values: CLAP keeps the app's, VST 3 takes the controller's,
/// which heard the app's and then changed.
fn waiting_values(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start(ctx);
    let gain = ParamId::new(id::GAIN);
    let n = |v| Normalized::new(v).expect("a normalized value");
    controller.set(gain, n(0.875)).expect("a value");
    cue_controller(&mut controller, 0, cue::VALUES, Some(0.25));
    assert_eq!(controller.take_notices(), [params(true, false)]);
    let kept = match ctx.format {
        #[cfg(feature = "clap")]
        Format::Clap => 0.875,
        #[cfg(feature = "vst3")]
        Format::Vst3 => 0.25,
    };
    assert_eq!(
        controller.unapplied().collect::<Vec<_>>(),
        [(gain, n(kept))]
    );
    run(&mut processor);
    let given = records(&controller_transcripts(&mut controller)[0], Kind::ParamIn);
    let last = given
        .iter()
        .rev()
        .find(|(param, _)| *param == id::GAIN)
        .expect("the gain was given");
    assert_eq!(last.1, spec::sent(ctx.format, id::GAIN, kept));
    assert_eq!(controller.unapplied().count(), 0);
    end(controller, processor);
}

/// The wake runs when a notice is raised, once until the next take, and not when nothing is. A CLAP notice wakes from
/// the audio thread and not from the plugin's own; a VST 3 one from the main thread.
fn the_wake(ctx: &Ctx<'_>) {
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&wakes);
    let plugin = try_load(
        ctx,
        ctx.rig.file(ctx.format),
        &spec::plugin_id(ctx.format),
        Some(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })),
    )
    .expect("the witness loads");
    let (mut controller, mut processor) = activate::<f32>(ctx, plugin);
    let _ = controller.take_notices();
    let seen = || wakes.load(Ordering::SeqCst);
    let raise = |controller: &mut Controller, processor: &mut Processor<f32>| match ctx.format {
        #[cfg(feature = "clap")]
        Format::Clap => {
            let value = Normalized::new(f64::from(cue::PROCESS) / 255.0).expect("normalized");
            controller
                .set(ParamId::new(id::SCRIPT), value)
                .expect("a value");
            run(processor);
        }
        #[cfg(feature = "vst3")]
        Format::Vst3 => {
            tell(controller, cue::DIRTY);
            run(processor);
        }
    };
    run(&mut processor);
    assert_eq!(seen(), 0, "nothing was raised");
    raise(&mut controller, &mut processor);
    assert_eq!(seen(), 1);
    raise(&mut controller, &mut processor);
    assert_eq!(seen(), 1, "once between two takes");
    assert_eq!(controller.take_notices().len(), 1);
    assert_eq!(seen(), 1, "a take wakes nothing");
    raise(&mut controller, &mut processor);
    assert_eq!(seen(), 2);
    end(controller, processor);
}

fn wrong_thread(ctx: &Ctx<'_>) {
    let (mut controller, processor) = start(ctx);
    tell(&mut controller, cue::MISUSE);
    assert_eq!(controller.take_notices(), []);
    assert_eq!(controller.counts().wrong_thread_calls, 1);
    end(controller, processor);
}

fn flood(ctx: &Ctx<'_>) {
    let (mut controller, processor) = start(ctx);
    tell(&mut controller, cue::FLOOD);
    assert_eq!(
        controller.counts().notices_lost,
        Losses::lost(spec::FLOOD_LOST)
    );
    end(controller, processor);
}

/// An inactive plugin tells what an active one does, its tail apart, which only an activation reads.
fn inactive(ctx: &Ctx<'_>) {
    let mut plugin = crate::cases::load(ctx);
    let _ = plugin.take_notices();
    for told in (cue::RESTART..=cue::CALLBACK).filter(|&told| told != cue::TAIL) {
        cue_plugin(&mut plugin, 0, told);
        assert_eq!(
            plugin.take_notices(),
            expected(ctx.format, told),
            "cue {told}"
        );
        assert_eq!(plugin.take_notices(), [], "after cue {told}");
    }
    cue_plugin(&mut plugin, 0, cue::TAIL);
    assert_eq!(plugin.take_notices(), []);
}

fn not_taken(ctx: &Ctx<'_>) {
    let (mut controller, processor) = start(ctx);
    for told in [cue::LATENCY, cue::TAIL, cue::DIRTY] {
        tell(&mut controller, told);
    }
    let mut deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    assert_eq!(
        deactivated.notices,
        [restart(RestartReasons::LATENCY), Notice::StateDirty]
    );
    assert_eq!(deactivated.plugin.take_notices(), []);
}

#[cfg(feature = "clap")]
fn a_callback_inactive(ctx: &Ctx<'_>) {
    let mut plugin = crate::cases::load(ctx);
    let calls = |plugin: &mut Plugin| records(&transcripts(plugin)[0], Kind::MainThread).len();
    cue_plugin(&mut plugin, 0, cue::CALLBACK_AGAIN);
    assert_eq!(calls(&mut plugin), 0, "not before the take");
    for made in 1..=3 {
        assert_eq!(plugin.take_notices(), []);
        assert_eq!(calls(&mut plugin), made);
    }
}

#[cfg(feature = "clap")]
fn a_callback_after_deactivation(ctx: &Ctx<'_>) {
    let (mut controller, processor) = start(ctx);
    tell(&mut controller, cue::CALLBACK);
    let mut deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    assert_eq!(deactivated.notices, []);
    assert_eq!(deactivated.plugin.take_notices(), [Notice::StateDirty]);
}

/// `request_callback` runs `on_main_thread` once, in the take, and what it tells is in that take.
#[cfg(feature = "clap")]
fn a_callback(ctx: &Ctx<'_>) {
    let (mut controller, processor) = start(ctx);
    tell(&mut controller, cue::CALLBACK);
    assert_eq!(main_thread_calls(&mut controller), 0, "not before the take");
    assert_eq!(controller.take_notices(), [Notice::StateDirty]);
    assert_eq!(main_thread_calls(&mut controller), 1);
    assert_eq!(controller.take_notices(), []);
    assert_eq!(main_thread_calls(&mut controller), 1);
    end(controller, processor);
}

#[cfg(feature = "clap")]
fn a_callback_again(ctx: &Ctx<'_>) {
    let (mut controller, processor) = start(ctx);
    tell(&mut controller, cue::CALLBACK_AGAIN);
    for calls in 1..=3 {
        assert_eq!(controller.take_notices(), []);
        assert_eq!(main_thread_calls(&mut controller), calls);
    }
    end(controller, processor);
}

#[cfg(feature = "clap")]
fn a_callback_before_activation(ctx: &Ctx<'_>) {
    let mut plugin = crate::cases::load(ctx);
    cue_plugin(&mut plugin, 0, cue::CALLBACK);
    let (mut controller, processor) = activate::<f32>(ctx, plugin);
    assert_eq!(main_thread_calls(&mut controller), 0);
    assert_eq!(controller.take_notices(), [Notice::StateDirty]);
    assert_eq!(main_thread_calls(&mut controller), 1);
    end(controller, processor);
}

/// The calls a plugin may make from `process`, made there.
#[cfg(feature = "clap")]
fn raised_in_a_block(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start(ctx);
    for told in [cue::RESTART, cue::TAIL, cue::PROCESS, cue::CALLBACK] {
        let value = Normalized::new(f64::from(told) / 255.0).expect("normalized");
        controller
            .set(ParamId::new(id::SCRIPT), value)
            .expect("a value");
        run(&mut processor);
        assert_eq!(
            main_thread_calls(&mut controller),
            0,
            "never inside a block"
        );
        assert_eq!(
            controller.take_notices(),
            expected(ctx.format, told),
            "cue {told}"
        );
    }
    assert_eq!(controller.counts(), ControllerCounts::default());
    end(controller, processor);
}

/// A plugin that says its ports changed when it is asked for another layout: the activation reads them after.
#[cfg(feature = "clap")]
fn a_layout_request(ctx: &Ctx<'_>) {
    let mut plugin = crate::cases::load(ctx);
    cue_plugin(&mut plugin, 0, cue::AT_ACTIVATION);
    let mono = tutti_plugin_types::Layout::new(
        &spec::ports(ctx.format),
        vec![Some(tutti_buffers::ChannelMap::MONO), None],
        vec![Some(tutti_buffers::ChannelMap::STEREO)],
    )
    .expect("one entry per audio port");
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(mono))
        .unwrap_or_else(|e| panic!("the witness does not activate: {e:?}"));
    assert_eq!(
        controller.take_notices(),
        [
            restart(RestartReasons::empty()),
            params(true, false),
            Notice::StateDirty
        ]
    );
    end(controller, processor);
}
