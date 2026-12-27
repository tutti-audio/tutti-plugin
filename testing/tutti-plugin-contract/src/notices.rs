//! The cases of the notices and the counts: `Controller::{take_notices, counts}` and the host's wake, over what the
//! test plugin's `Script` parameter makes it tell.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::hosting::{Controller, Hosting, Plugin, Processor};
use tutti_buffers::Float;
use tutti_plugin_host::ControllerCounts;
use tutti_plugin_types::{EditKind, Notice, ParamId, RestartReasons, TrackInfo};
use tutti_shared_plugin::transcript::Kind;
use tutti_units::{Latency, Losses, Normalized, Samples, Tail};

use crate::cases::{
    Case, CaseContext, controller_transcripts, deactivate, transcripts, trigger_controller,
    trigger_plugin, try_load,
};
use crate::process::{Audio, block, end, layout, main_signal, records, setup};
use crate::spec::{id, script, trigger};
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
        ("activation_satisfies_earlier_notices", before_activation),
        ("notices_during_activation_are_not_lost", during_activation),
        ("an_inactive_plugins_notices_are_taken", inactive),
        ("deactivation_returns_the_notices_not_taken", not_taken),
        ("a_values_change_and_a_waiting_value", waiting_values),
        ("notify_runs_once_between_takes", the_wake),
        ("a_call_from_a_thread_of_the_plugins_own", own_thread),
        ("commands_the_queue_cannot_take_are_counted", flood),
    ];
    if format == Format::Au {
        // Nothing queues what an Audio Unit tells.
        list.retain(|(name, _)| *name != "commands_the_queue_cannot_take_are_counted");
    }
    list.extend(format_cases(format));
    list
}

fn format_cases(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        // Only CLAP has a main-thread callback, and only from its processor can the test plugin tell its host anything.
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
                "a_callback_outlives_the_activation",
                a_callback_after_deactivation,
            ),
            (
                "a_callback_from_before_activation_runs",
                a_callback_before_activation,
            ),
            ("notices_raised_in_a_block_are_taken", raised_in_a_block),
            (
                "a_layout_request_satisfies_its_port_notice",
                a_layout_request,
            ),
            ("requests_to_clear_parameters_are_told", clears),
            ("requests_to_clear_past_the_bound_are_counted", many_clears),
        ],
        Format::Vst3 | Format::Au => vec![],
    }
}

fn start(context: &CaseContext<'_>) -> (Controller, Processor<f32>) {
    activate(context, crate::cases::load(context))
}

fn activate<F: Float>(context: &CaseContext<'_>, plugin: Plugin) -> (Controller, Processor<F>) {
    plugin
        .activate::<F>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"))
}

fn run(processor: &mut Processor<f32>) {
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(processor, FRAMES, None, &inputs, &mut outputs).expect("a block");
}

/// The test plugin tells what `trigger` names, on the main thread.
fn tell(controller: &mut Controller, trigger: u8) {
    trigger_controller(controller, 0, trigger, None);
}

/// How often the test plugin's `on_main_thread` has run.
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

/// What each trigger is told as: the header's calls of the two formats, one notice each.
fn expected(format: Format, told: u8) -> Vec<Notice> {
    let clap = match format {
        Format::Clap => true,
        Format::Vst3 => false,
        Format::Au => return au_expected(told),
    };
    let only = |here: bool, notice: Notice| if here { vec![notice] } else { vec![] };
    match told {
        trigger::RESTART => vec![restart(RestartReasons::empty())],
        trigger::LATENCY => vec![restart(RestartReasons::LATENCY)],
        trigger::AUDIO_PORTS | trigger::NOTE_PORTS => vec![restart(RestartReasons::PORTS)],
        trigger::RELOAD => only(!clap, restart(RestartReasons::RELOAD)),
        trigger::AUDIO_NAMES | trigger::NOTE_NAMES => vec![Notice::PortsRenamed],
        trigger::VALUES => vec![params(true, false)],
        trigger::TEXT | trigger::INFO | trigger::ALL_PARAMS => vec![params(false, true)],
        trigger::TAIL => only(clap, Notice::TailChanged(finite(spec::DEFAULT_TAIL))),
        trigger::DIRTY => vec![Notice::StateDirty],
        trigger::PROCESS => only(clap, Notice::ProcessRequested),
        trigger::CALLBACK => only(clap, Notice::StateDirty),
        other => panic!("no expectation of the trigger {other}"),
    }
}

/// What each trigger is told as by an Audio Unit: its latency, buses, invalidation, values, tree and tail, and nothing
/// else its interface has.
fn au_expected(told: u8) -> Vec<Notice> {
    match told {
        trigger::LATENCY => vec![restart(RestartReasons::LATENCY)],
        trigger::AUDIO_PORTS => vec![restart(RestartReasons::PORTS)],
        trigger::RELOAD => vec![restart(RestartReasons::RELOAD)],
        trigger::VALUES => vec![params(true, false)],
        trigger::INFO | trigger::ALL_PARAMS => vec![params(false, true)],
        trigger::TAIL => vec![Notice::TailChanged(finite(spec::DEFAULT_TAIL))],
        _ => Vec::new(),
    }
}

/// An activation leaves nothing to take, and a take that finds nothing runs no main-thread call.
fn nothing_to_take(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context);
    assert_eq!(controller.take_notices(), []);
    run(&mut processor);
    assert_eq!(controller.take_notices(), []);
    assert_eq!(main_thread_calls(&mut controller), 0);
    assert_eq!(controller.counts(), ControllerCounts::default());
    end(controller, processor);
}

/// Every restart, rescan, state and process call, one at a time; a second take is empty.
fn each_call(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context);
    for told in trigger::RESTART..=trigger::CALLBACK {
        tell(&mut controller, told);
        assert_eq!(
            controller.take_notices(),
            expected(context.format, told),
            "trigger {told}"
        );
        assert_eq!(controller.take_notices(), [], "after trigger {told}");
    }
    assert_eq!(controller.counts(), ControllerCounts::default());
    end(controller, processor);
}

/// Everything at once, raised last first: one of each, in the order the layer documents.
fn in_order(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context);
    trigger_controller(
        &mut controller,
        script::PAST_CAP_TAIL,
        trigger::EVERYTHING,
        None,
    );
    let tail = Notice::TailChanged(finite(spec::PAST_CAP_TAIL));
    let expected = match context.format {
        Format::Clap => vec![
            restart(RestartReasons::PORTS | RestartReasons::LATENCY),
            params(true, true),
            Notice::PortsRenamed,
            tail,
            Notice::StateDirty,
            Notice::ProcessRequested,
        ],
        Format::Vst3 => vec![
            restart(RestartReasons::all()),
            params(true, true),
            Notice::PortsRenamed,
            tail,
            Notice::StateDirty,
        ],
        Format::Au => vec![
            restart(RestartReasons::PORTS | RestartReasons::LATENCY | RestartReasons::RELOAD),
            params(true, true),
            tail,
        ],
    };
    assert_eq!(controller.take_notices(), expected);
    assert_eq!(controller.take_notices(), []);
    end(controller, processor);
}

fn twice(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context);
    tell(&mut controller, trigger::TWICE);
    tell(&mut controller, trigger::TWICE);
    let mut told = vec![params(true, false)];
    // Apple's interface has no dirty state.
    if context.format != Format::Au {
        told.push(Notice::StateDirty);
    }
    assert_eq!(controller.take_notices(), told);
    end(controller, processor);
}

/// The activation keeps the latency it read; the next one reads the new one, and nothing is told again.
fn a_restart(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context);
    trigger_controller(&mut controller, script::DELAY, trigger::LATENCY, None);
    assert_eq!(
        controller.take_notices(),
        [restart(RestartReasons::LATENCY)]
    );
    assert_eq!(controller.activation().latency(), Latency::ZERO);
    let (mut controller, processor) = activate::<f32>(context, deactivate(controller, processor));
    assert_eq!(
        controller.activation().latency(),
        Latency::new(Samples::new(spec::LATENCY as usize)).expect("a latency")
    );
    assert_eq!(controller.take_notices(), []);
    end(controller, processor);
}

/// CLAP says its tail changed; a VST 3 tail is read at each take and compared with the last.
fn a_tail_change(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context);
    let told = match context.format {
        Format::Clap | Format::Au => trigger::TAIL,
        Format::Vst3 => 0,
    };
    trigger_controller(&mut controller, script::PAST_CAP_TAIL, told, None);
    // In process it can be read before the notice is taken, and reading takes nothing.
    if matches!(controller, Controller::Local(..)) {
        assert_eq!(controller.tail(), finite(spec::PAST_CAP_TAIL));
    }
    assert_eq!(
        controller.take_notices(),
        [Notice::TailChanged(finite(spec::PAST_CAP_TAIL))]
    );
    assert_eq!(
        controller.activation().tail(),
        finite(spec::DEFAULT_TAIL),
        "the activation keeps what it read"
    );
    assert_eq!(controller.tail(), finite(spec::PAST_CAP_TAIL), "now");
    assert_eq!(controller.take_notices(), []);
    trigger_controller(&mut controller, 0, told, None);
    assert_eq!(
        controller.take_notices(),
        [Notice::TailChanged(finite(spec::DEFAULT_TAIL))]
    );
    end(controller, processor);
}

/// An inactive plugin tells everything: the first take holds what no activation reads.
fn before_activation(context: &CaseContext<'_>) {
    let mut plugin = crate::cases::load(context);
    trigger_plugin(&mut plugin, 0, trigger::EVERYTHING);
    let (mut controller, processor) = activate::<f32>(context, plugin);
    let expected = match context.format {
        Format::Clap => vec![Notice::StateDirty, Notice::ProcessRequested],
        Format::Vst3 => vec![restart(RestartReasons::RELOAD), Notice::StateDirty],
        Format::Au => vec![restart(RestartReasons::RELOAD)],
    };
    assert_eq!(controller.take_notices(), expected);
    assert_eq!(controller.take_notices(), []);
    end(controller, processor);
}

/// A plugin that tells while it is activated: the latency (and CLAP's tail) are read after, so are not told again; a
/// restart, a values change and a changed state are.
fn during_activation(context: &CaseContext<'_>) {
    let mut plugin = crate::cases::load(context);
    trigger_plugin(&mut plugin, 0, trigger::AT_ACTIVATION);
    let (mut controller, processor) = activate::<f32>(context, plugin);
    let told = match context.format {
        Format::Clap | Format::Vst3 => vec![
            restart(RestartReasons::empty()),
            params(true, false),
            Notice::StateDirty,
        ],
        Format::Au => vec![params(true, false)],
    };
    assert_eq!(controller.take_notices(), told);
    end(controller, processor);
}

/// A value waits for a block while the plugin changes its values: the plugin's newer value stands, and the one set
/// before is not given. A value set after the change and before the take stays in VST 3, whose controller heard it;
/// CLAP does not say which came first, and in process drops it too. From a server it is dropped only when it was set
/// before the server's notice arrived.
fn waiting_values(context: &CaseContext<'_>) {
    let gain = ParamId::new(id::GAIN);
    let n = |v| Normalized::new(v).expect("a normalized value");
    let changed = || {
        let (mut controller, processor) = start(context);
        trigger_controller(&mut controller, 0, trigger::VALUES_AT_TRACK, None);
        controller.set(gain, n(0.875)).expect("a value");
        controller
            .set_track(&TrackInfo::default())
            .expect("a track");
        (controller, processor)
    };
    let gains = |controller: &mut Controller| -> Vec<f64> {
        records(&controller_transcripts(controller)[0], Kind::ParamIn)
            .iter()
            .filter(|(param, _)| *param == id::GAIN)
            .map(|&(_, value)| value)
            .collect()
    };

    let (mut controller, mut processor) = changed();
    let told = match context.format {
        Format::Clap | Format::Vst3 => vec![params(true, false)],
        // A unit that changes a value of its own sets it on its parameter, which is told as an edit too.
        Format::Au => vec![
            params(true, false),
            Notice::Edit {
                id: gain,
                kind: EditKind::Value(n(0.25)),
            },
        ],
    };
    assert_eq!(controller.take_notices(), told);
    // A VST 3 value that waited becomes the controller's.
    let waiting = match context.format {
        Format::Clap | Format::Au => vec![],
        Format::Vst3 => vec![(gain, n(0.25))],
    };
    assert_eq!(controller.pending(), waiting);
    assert_eq!(controller.value(gain).expect("a value"), n(0.25));
    let before = gains(&mut controller).len();
    run(&mut processor);
    let given = match context.format {
        Format::Clap | Format::Au => vec![],
        Format::Vst3 => vec![spec::sent(context.format, id::GAIN, 0.25)],
    };
    assert_eq!(gains(&mut controller)[before..], given);
    end(controller, processor);

    let (mut controller, processor) = changed();
    controller.set(gain, n(0.5)).expect("a value");
    let _ = controller.take_notices();
    // The notice of a server arrived before the answer of `set_track`, so this value is known to be after it.
    let waiting = match (context.format, context.hosting) {
        // An Audio Unit's value is set at the call in process.
        (Format::Clap | Format::Au, Hosting::InProcess) => vec![],
        _ => vec![(gain, n(0.5))],
    };
    assert_eq!(controller.pending(), waiting);
    end(controller, processor);

    // What waits at a deactivation is what the change left.
    let (controller, processor) = changed();
    let deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    let waiting = match context.format {
        Format::Clap | Format::Au => vec![],
        Format::Vst3 => vec![(gain, n(0.25))],
    };
    assert_eq!(deactivated.pending, waiting);
}

/// The test plugin, loaded by a host that counts its wakes.
fn load_counting_wakes(context: &CaseContext<'_>) -> (Plugin, Arc<AtomicUsize>) {
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&wakes);
    let plugin = try_load(
        context,
        context.plugin_files.file(context.format),
        &spec::plugin_id(context.format),
        Some(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })),
    )
    .expect("the test plugin loads");
    (plugin, wakes)
}

/// The wake runs when a notice is raised, once until the next take, and not when nothing is. A CLAP notice wakes from
/// the audio thread and not from the plugin's own; a VST 3 one from the main thread.
fn the_wake(context: &CaseContext<'_>) {
    let (plugin, wakes) = load_counting_wakes(context);
    let (mut controller, mut processor) = activate::<f32>(context, plugin);
    let _ = controller.take_notices();
    let raise = |controller: &mut Controller, processor: &mut Processor<f32>| match context.format {
        Format::Clap => {
            let value = Normalized::new(f64::from(trigger::PROCESS) / 255.0).expect("normalized");
            controller
                .set(ParamId::new(id::SCRIPT), value)
                .expect("a value");
            run(processor);
        }
        Format::Vst3 => {
            tell(controller, trigger::DIRTY);
            run(processor);
        }
        Format::Au => {
            tell(controller, trigger::VALUES);
            run(processor);
        }
    };
    run(&mut processor);
    // An Audio Unit's load is answered with a wake.
    let loaded = usize::from(context.format == Format::Au);
    // The answer can be there before its wake has run.
    crate::au::pump_until(|| wakes.load(Ordering::SeqCst) >= loaded);
    let seen = || wakes.load(Ordering::SeqCst) - loaded;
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

/// A `[main-thread]` call from another thread is refused in CLAP and counted. VST 3's component handler is taken from it,
/// as plugins made with JUCE call it, and an Audio Unit tells its host from any.
fn own_thread(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context);
    tell(&mut controller, trigger::MISUSE);
    let (raised, refused) = match context.format {
        Format::Clap => (vec![], 1),
        Format::Vst3 => (vec![Notice::StateDirty], 0),
        Format::Au => (vec![restart(RestartReasons::LATENCY)], 0),
    };
    assert_eq!(controller.take_notices(), raised);
    assert_eq!(controller.counts().wrong_thread_calls, refused);
    end(controller, processor);
}

/// One notice per parameter, with all that was asked for it. The flags are `params.h`'s.
fn clears(context: &CaseContext<'_>) {
    let clear = |id, automation, modulation| Notice::ParamClearRequested {
        id: ParamId::new(id),
        automation,
        modulation,
    };
    let expected = [
        clear(id::GAIN, true, false),
        clear(id::MODE, false, true),
        clear(id::TONE, true, true),
        clear(id::METER, true, true),
        // Not a parameter of the plugin: one it removed.
        clear(4000, true, true),
    ];
    let (mut controller, processor) = start(context);
    tell(&mut controller, trigger::CLEAR);
    tell(&mut controller, trigger::CLEAR);
    assert_eq!(controller.take_notices(), expected);
    assert_eq!(controller.take_notices(), []);
    end(controller, processor);
    // Asked while inactive, it is still owed after an activation.
    let mut plugin = crate::cases::load(context);
    let _ = plugin.take_notices();
    trigger_plugin(&mut plugin, 0, trigger::CLEAR);
    assert_eq!(plugin.take_notices(), expected);
    trigger_plugin(&mut plugin, 0, trigger::CLEAR);
    let layout = crate::process::layout(context, false);
    let (mut controller, processor) = plugin
        .activate::<f32>(crate::process::setup(layout))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    assert_eq!(controller.take_notices(), expected);
    end(controller, processor);
}

/// Two calls of the plugin name 400 parameters before a take: 256 requests are kept and the rest counted.
fn many_clears(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context);
    tell(&mut controller, trigger::CLEAR_MANY);
    tell(&mut controller, trigger::CLEAR_MORE);
    let expected: Vec<Notice> = (1000..1256)
        .map(|id| Notice::ParamClearRequested {
            id: ParamId::new(id),
            automation: true,
            modulation: true,
        })
        .collect();
    assert_eq!(controller.take_notices(), expected);
    let lost = Losses::lost(u64::from(2 * spec::CLEARED) - 256);
    assert_eq!(controller.counts().notices_lost, lost);
    end(controller, processor);
}

fn flood(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context);
    tell(&mut controller, trigger::FLOOD);
    assert_eq!(
        controller.counts().notices_lost,
        Losses::lost(spec::FLOOD_LOST)
    );
    end(controller, processor);
}

/// An inactive plugin tells what an active one does, its tail apart, which only an activation reads.
fn inactive(context: &CaseContext<'_>) {
    let mut plugin = crate::cases::load(context);
    let _ = plugin.take_notices();
    for told in (trigger::RESTART..=trigger::CALLBACK).filter(|&told| told != trigger::TAIL) {
        trigger_plugin(&mut plugin, 0, told);
        assert_eq!(
            plugin.take_notices(),
            expected(context.format, told),
            "trigger {told}"
        );
        assert_eq!(plugin.take_notices(), [], "after trigger {told}");
    }
    trigger_plugin(&mut plugin, 0, trigger::TAIL);
    assert_eq!(plugin.take_notices(), []);
}

fn not_taken(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context);
    for told in [trigger::LATENCY, trigger::TAIL, trigger::DIRTY] {
        tell(&mut controller, told);
    }
    let mut deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    let told = match context.format {
        Format::Clap | Format::Vst3 => {
            vec![restart(RestartReasons::LATENCY), Notice::StateDirty]
        }
        Format::Au => vec![restart(RestartReasons::LATENCY)],
    };
    assert_eq!(deactivated.notices, told);
    assert_eq!(deactivated.plugin.take_notices(), []);
}

/// Each take makes the call asked for from inside the last one, and wakes the app for the next.
fn a_callback_inactive(context: &CaseContext<'_>) {
    let (mut plugin, wakes) = load_counting_wakes(context);
    let calls = |plugin: &mut Plugin| records(&transcripts(plugin)[0], Kind::MainThread).len();
    trigger_plugin(&mut plugin, 0, trigger::CALLBACK_AGAIN);
    assert_eq!(calls(&mut plugin), 0, "not before the take");
    for made in 1..=3 {
        assert_eq!(plugin.take_notices(), []);
        assert_eq!(calls(&mut plugin), made);
        assert_eq!(wakes.load(Ordering::SeqCst), made);
    }
}

fn a_callback_after_deactivation(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context);
    tell(&mut controller, trigger::CALLBACK);
    let mut deactivated = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    assert_eq!(deactivated.notices, []);
    assert_eq!(deactivated.plugin.take_notices(), [Notice::StateDirty]);
}

/// `request_callback` runs `on_main_thread` once, in the take, and what it tells is in that take.
fn a_callback(context: &CaseContext<'_>) {
    let (mut controller, processor) = start(context);
    tell(&mut controller, trigger::CALLBACK);
    assert_eq!(main_thread_calls(&mut controller), 0, "not before the take");
    assert_eq!(controller.take_notices(), [Notice::StateDirty]);
    assert_eq!(main_thread_calls(&mut controller), 1);
    assert_eq!(controller.take_notices(), []);
    assert_eq!(main_thread_calls(&mut controller), 1);
    end(controller, processor);
}

/// As [`a_callback_inactive`], of an active plugin.
fn a_callback_again(context: &CaseContext<'_>) {
    let (plugin, wakes) = load_counting_wakes(context);
    let (mut controller, processor) = activate::<f32>(context, plugin);
    let _ = controller.take_notices();
    tell(&mut controller, trigger::CALLBACK_AGAIN);
    for calls in 1..=3 {
        assert_eq!(controller.take_notices(), []);
        assert_eq!(main_thread_calls(&mut controller), calls);
        assert_eq!(wakes.load(Ordering::SeqCst), calls);
    }
    end(controller, processor);
}

fn a_callback_before_activation(context: &CaseContext<'_>) {
    let mut plugin = crate::cases::load(context);
    trigger_plugin(&mut plugin, 0, trigger::CALLBACK);
    let (mut controller, processor) = activate::<f32>(context, plugin);
    assert_eq!(main_thread_calls(&mut controller), 0);
    assert_eq!(controller.take_notices(), [Notice::StateDirty]);
    assert_eq!(main_thread_calls(&mut controller), 1);
    end(controller, processor);
}

/// The calls a plugin may make from `process`, made there.
fn raised_in_a_block(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context);
    for told in [
        trigger::RESTART,
        trigger::TAIL,
        trigger::PROCESS,
        trigger::CALLBACK,
    ] {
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
            expected(context.format, told),
            "trigger {told}"
        );
    }
    assert_eq!(controller.counts(), ControllerCounts::default());
    end(controller, processor);
}

/// A plugin that says its ports changed when it is asked for another layout: the activation reads them after.
fn a_layout_request(context: &CaseContext<'_>) {
    let mut plugin = crate::cases::load(context);
    trigger_plugin(&mut plugin, 0, trigger::AT_ACTIVATION);
    let mono = tutti_plugin_types::Layout::new(
        &spec::ports(context.format),
        vec![Some(tutti_buffers::ChannelMap::MONO), None],
        vec![Some(tutti_buffers::ChannelMap::STEREO)],
    )
    .expect("one entry per audio port");
    let (mut controller, processor) = plugin
        .activate::<f32>(setup(mono))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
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
