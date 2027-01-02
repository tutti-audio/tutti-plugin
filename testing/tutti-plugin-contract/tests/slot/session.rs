//! What whoever keeps a project's plugins asks of a slot: a save that is never refused, the
//! parameters' names, when a node is out of date, the bypass and the track in what is saved, and
//! answers with no audio running.

#[cfg(target_os = "linux")]
use std::path::Path;
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::Wake;

use tutti_buffers::ChannelMap;

use tutti_plugin_slot::{Call, Epoch, SaveError};
use tutti_plugin_types::{Activation, ErrorKind, Notice, TrackInfo};
use tutti_shared_plugin::transcript::Kind;
use tutti_units::Latency;

use super::*;
#[cfg(target_os = "linux")]
use crate::turns::HeldServer;

/// The knob value at which the test plugin does what `trigger` names.
fn scripted(trigger: u8) -> f64 {
    f64::from(trigger) / 255.0
}

/// Loads a state into the slot's plugin at which the test plugin does what `trigger` names, as
/// it loads it.
pub(crate) fn load_scripted<P: Instance>(
    slot: &mut PluginSlot<P>,
    word: u32,
    trigger: u8,
    gain: f64,
) {
    let state = State::new(transcript::encode(&Saved {
        word,
        values: [gain, 0.0, 0.0, 0.0, scripted(trigger), 0.5],
        ..Saved::default()
    }));
    let call = slot
        .restore(&SavedSlot {
            state: Some(state),
            ..SavedSlot::default()
        })
        .expect("asked");
    slot.wait(call).expect("restored");
}

fn said<P: Instance>(
    slot: &mut PluginSlot<P>,
    mut is_it: impl FnMut(&SlotEvent) -> bool,
) -> Vec<SlotEvent> {
    let start = Instant::now();
    let mut said = Vec::new();
    loop {
        while let Some(event) = slot.try_next_event() {
            let is_found = is_it(&event);
            said.push(event);
            if is_found {
                return said;
            }
        }
        assert!(start.elapsed() < LIMIT, "not said: {said:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn started<P: Instance>(slot: &mut PluginSlot<P>) {
    said(slot, |event| matches!(event, SlotEvent::Started { .. }));
}

/// Waits for the answer without ever waiting for a block, as `wait` would be free to.
fn answered<P: Instance, T, E>(slot: &mut PluginSlot<P>, mut call: Call<T, E>) -> Result<T, E> {
    let start = Instant::now();
    loop {
        match slot.try_wait(&mut call) {
            Ok(answer) => return Ok(answer),
            Err(TryWaitError::Failed(error)) => return Err(error),
            Err(TryWaitError::Pending) => assert!(start.elapsed() < LIMIT, "never answered"),
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn saved<P: Instance>(slot: &mut PluginSlot<P>) -> SavedSlot {
    let call = slot.save();
    slot.wait(call).expect("saved")
}

fn gain_of(saved: &SavedSlot) -> Option<f64> {
    let gain = saved.params.iter().find(|p| p.id == id(spec::id::GAIN));
    gain.map(|p| p.value.get())
}

/// Two blocks of the audio thread's, whatever there is to play.
fn run<P: Instance>(processor: &mut SlotProcessor<P, f32>, layout: &Layout) {
    for _ in 0..2 {
        let _ = block(processor, layout);
    }
}

fn narrower(setup: &Setup) -> Setup {
    let mut narrower = setup.clone();
    narrower.max_block = MaxBlock::new(Samples::new(2 * FRAMES)).expect("a block");
    narrower
}

/// A node made at one epoch fits until the ports, the parameters or the latency are others.
pub(crate) fn the_node_epoch_changes_when_a_node_no_longer_fits<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let mut epochs: Vec<Epoch> = vec![slot.node_epoch()];
    let mut changed = |slot: &PluginSlot<P>, what: &str| {
        let now = slot.node_epoch();
        assert!(!epochs.contains(&now), "{what}: {now:?} among {epochs:?}");
        epochs.push(now);
        now
    };
    install(&mut slot, load());
    let installed = changed(&slot, "the first plugin");
    let mut processor = slot.processor();
    run(&mut processor, &setup.layout);

    // A save, a restore that keeps the parameters, and a restart with the same latency.
    let kept = saved(&mut slot);
    let call = slot.restore(&kept).expect("asked");
    slot.wait(call).expect("restored");
    let call = slot.configure(narrower(setup)).expect("asked");
    slot.wait(call).expect("configured");
    assert_eq!(slot.node_epoch(), installed);

    // Another layout, and back.
    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    assert_eq!(slot.node_epoch(), installed, "a removal");
    let mut off = setup.clone();
    let ports = slot.activation().expect("active once").ports().clone();
    // The aux input on where it was off, and the other way round.
    let mut inputs = setup.layout.inputs().to_vec();
    inputs[1] = match inputs[1] {
        Some(_) => None,
        None => Some(ChannelMap::MONO),
    };
    off.layout = Layout::new(&ports, inputs, setup.layout.outputs().to_vec())
        .expect("one entry per audio port");
    install(&mut slot, load());
    let call = slot.configure(off).expect("asked");
    slot.wait(call).expect("configured");
    changed(&slot, "other ports");
    let call = slot.configure(setup.clone()).expect("asked");
    slot.wait(call).expect("configured");
    changed(&slot, "ports that go back");

    // Another latency, which the plugin asks a restart for.
    let before = slot.node_epoch();
    load_scripted(&mut slot, spec::script::DELAY, spec::trigger::LATENCY, 0.5);
    let start = Instant::now();
    while slot.node_epoch() == before {
        while slot.try_next_event().is_some() {}
        assert!(start.elapsed() < LIMIT, "the latency never changed");
        std::thread::sleep(Duration::from_millis(2));
    }
    changed(&slot, "another latency");

    // Another instance in place of this one, with knobs of its own.
    let call = slot.replace(load(), setup.clone()).expect("asked");
    slot.wait(call).expect("replaced");
    changed(&slot, "other knobs");

    // A save of a plugin with a latency, restored over what has none, with no plugin there.
    load_scripted(&mut slot, spec::script::DELAY, spec::trigger::LATENCY, 0.5);
    said(
        &mut slot,
        |event| matches!(event, SlotEvent::Started { latency: Some(latency) } if *latency != Latency::ZERO),
    );
    let late = saved(&mut slot);
    let call = slot.replace(load(), setup.clone()).expect("asked");
    slot.wait(call).expect("replaced");
    let made = slot.node_epoch();
    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    let call = slot.restore(&late).expect("asked");
    slot.wait(call).expect("restored");
    install(&mut slot, load());
    assert_eq!(
        slot.activation().map(Activation::latency),
        late.activation.as_ref().map(Activation::latency)
    );
    assert_ne!(slot.node_epoch(), made, "the latency of a restored save");
}

/// A knob such as a quality or a lookahead: turned, the plugin asks to be restarted with another latency, and a node
/// made before no longer fits.
pub(crate) fn a_knob_gives_the_plugin_another_latency<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    install(&mut slot, load());
    load_scripted(&mut slot, 0, spec::trigger::LATENCY_KNOB, 0.5);
    let mut processor = slot.processor();
    let latency =
        |slot: &PluginSlot<P>| slot.activation().map(|active| active.latency().get().get());
    let turn =
        |slot: &mut PluginSlot<P>, processor: &mut SlotProcessor<P, f32>, to: f64, frames: u32| {
            knob(slot, spec::id::TONE, to);
            let start = Instant::now();
            while latency(slot) != Some(frames as usize) {
                run(processor, &setup.layout);
                while slot.try_next_event().is_some() {}
                assert!(
                    start.elapsed() < LIMIT,
                    "the latency never became {frames}: {:?}",
                    latency(slot)
                );
                std::thread::sleep(Duration::from_millis(2));
            }
        };
    let tone = slot
        .params()
        .param(id(spec::id::TONE))
        .expect("a knob")
        .load()
        .get();
    let made = slot.node_epoch();
    turn(&mut slot, &mut processor, 1.0, spec::trigger::LATENCY_STEP);
    assert_ne!(slot.node_epoch(), made, "another latency");
    let longer = slot.node_epoch();
    turn(&mut slot, &mut processor, tone, 0);
    assert_ne!(slot.node_epoch(), longer, "and back");
}

/// The restarts the slot did in `time`, in which blocks ran and all it said was read.
fn restarts<P: Instance>(
    slot: &mut PluginSlot<P>,
    processor: &mut SlotProcessor<P, f32>,
    layout: &Layout,
    time: Duration,
) -> (usize, Vec<SlotEvent>) {
    let start = Instant::now();
    let mut said = Vec::new();
    while start.elapsed() < time {
        run(processor, layout);
        said.extend(std::iter::from_fn(|| slot.try_next_event()));
        std::thread::sleep(Duration::from_millis(2));
    }
    let started = |event: &&SlotEvent| matches!(event, SlotEvent::Started { .. });
    (said.iter().filter(started).count(), said)
}

/// A plugin that says in one call that its ports changed and that it wants a restart is restarted once.
pub(crate) fn a_restart_asked_beside_another_reason_is_one_restart<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    install(&mut slot, load());
    let mut processor = slot.processor();
    while slot.try_next_event().is_some() {}
    load_scripted(&mut slot, 0, spec::trigger::PORTS_AND_RESTART, 0.5);
    let (restarts, said) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(500),
    );
    assert_eq!(restarts, 1, "{said:?}");
}

/// A plugin that asks for a restart from inside every activation plays between them, one restart a second, and the
/// slot's calls come back meanwhile.
pub(crate) fn a_plugin_that_asks_with_each_activation_plays_between<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    install(&mut slot, load());
    load_scripted(&mut slot, 0, spec::trigger::AT_ACTIVATION, 0.5);
    while slot.try_next_event().is_some() {}
    let mut processor = slot.processor();
    // The activation that begins it.
    let configure = slot.configure(narrower(setup)).expect("asked");
    slot.wait(configure).expect("configured");
    // What the configure and a restart done at once said.
    while slot.try_next_event().is_some() {}
    let (restarts, said) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(2500),
    );
    // One a second after the last, for as long as the trial looks, and never more.
    assert!((1..=4).contains(&restarts), "{restarts}: {said:?}");
    assert!(!slot.is_moving());
}

/// Restarts asked within a second of one give one restart when the second is over, with what the plugin has by
/// then, and another plugin takes nothing of one that is kept.
pub(crate) fn restarts_asked_soon_after_one_are_done_once<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    install(&mut slot, load());
    load_scripted(&mut slot, 0, spec::trigger::LATENCY_KNOB, 0.5);
    let mut processor = slot.processor();
    let latency =
        |slot: &PluginSlot<P>| slot.activation().map(|active| active.latency().get().get());
    let tone = slot
        .params()
        .param(id(spec::id::TONE))
        .expect("a knob")
        .load()
        .get();
    while slot.try_next_event().is_some() {}
    knob(&slot, spec::id::TONE, 1.0);
    let (first, said) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(200),
    );
    assert_eq!(first, 1, "the first is done at once: {said:?}");
    assert_eq!(latency(&slot), Some(spec::trigger::LATENCY_STEP as usize));
    // Back, up, and back: asked three times within the second.
    for to in [tone, 1.0, tone] {
        knob(&slot, spec::id::TONE, to);
        let (restarts, said) = restarts(
            &mut slot,
            &mut processor,
            &setup.layout,
            Duration::from_millis(50),
        );
        assert_eq!(restarts, 0, "kept: {said:?}");
    }
    let (kept, said) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(2000),
    );
    assert_eq!(kept, 1, "done once: {said:?}");
    assert_eq!(latency(&slot), Some(0), "with the latency of the last turn");

    // One more, kept, and the plugin is taken away: nothing is restarted.
    knob(&slot, spec::id::TONE, 1.0);
    let (_, _) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(100),
    );
    knob(&slot, spec::id::TONE, tone);
    let (_, _) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(100),
    );
    let remove = slot.remove().expect("asked");
    slot.wait(remove).expect("removed");
    install(&mut slot, load());
    while slot.try_next_event().is_some() {}
    let (after, said) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(1500),
    );
    assert_eq!(after, 0, "{said:?}");
}

/// A restart kept for the spacing is started when asked for, once, and the slot moves until the plugin plays.
pub(crate) fn a_kept_restart_is_started_when_asked<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    assert!(!slot.start_kept_restart(), "an empty slot");
    install(&mut slot, load());
    assert!(!slot.start_kept_restart(), "nothing is kept");
    assert!(!slot.is_moving());
    load_scripted(&mut slot, 0, spec::trigger::LATENCY_KNOB, 0.5);
    let mut processor = slot.processor();
    let latency =
        |slot: &PluginSlot<P>| slot.activation().map(|active| active.latency().get().get());
    let tone = slot
        .params()
        .param(id(spec::id::TONE))
        .expect("a knob")
        .load()
        .get();
    while slot.try_next_event().is_some() {}
    for to in [1.0, tone] {
        knob(&slot, spec::id::TONE, to);
        let (_, _) = restarts(
            &mut slot,
            &mut processor,
            &setup.layout,
            Duration::from_millis(100),
        );
    }
    // The first turn was done at once, the turn back is kept.
    assert_eq!(latency(&slot), Some(spec::trigger::LATENCY_STEP as usize));
    assert!(!slot.is_moving());

    assert!(slot.start_kept_restart());
    assert!(slot.is_moving());
    assert!(!slot.start_kept_restart(), "asked twice");
    let (started, said) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(400),
    );
    assert_eq!(started, 1, "{said:?}");
    assert!(!slot.is_moving());
    assert_eq!(latency(&slot), Some(0));
    // The kept one was that one: none comes when the second is over.
    let (later, said) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(1500),
    );
    assert_eq!(later, 0, "{said:?}");
}

/// What the plugin asks for as it is given a knob, which no poll has looked at yet, is started too.
pub(crate) fn a_restart_not_yet_looked_at_is_started<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    install(&mut slot, load());
    load_scripted(&mut slot, 0, spec::trigger::LATENCY_KNOB, 0.5);
    let mut processor = slot.processor();
    while slot.try_next_event().is_some() {}
    knob(&slot, spec::id::TONE, 1.0);
    let (first, said) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(200),
    );
    assert_eq!(first, 1, "{said:?}");
    knob(&slot, spec::id::TONE, 0.5);
    assert!(slot.start_kept_restart());
    assert!(slot.is_moving());
}

/// A restart whose second is over is done within the call, and what it says wakes whoever polls.
pub(crate) fn a_restart_done_within_the_call_wakes<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    struct Woken(AtomicUsize);
    impl Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    install(&mut slot, load());
    load_scripted(&mut slot, 0, spec::trigger::LATENCY_KNOB, 0.5);
    let mut processor = slot.processor();
    let tone = slot
        .params()
        .param(id(spec::id::TONE))
        .expect("a knob")
        .load()
        .get();
    while slot.try_next_event().is_some() {}
    for to in [1.0, tone] {
        knob(&slot, spec::id::TONE, to);
        let (_, _) = restarts(
            &mut slot,
            &mut processor,
            &setup.layout,
            Duration::from_millis(100),
        );
    }
    let woken = Arc::new(Woken(AtomicUsize::new(0)));
    let waker = Waker::from(Arc::clone(&woken));
    let mut cx = Context::from_waker(&waker);
    while slot.poll_next_event(&mut cx).is_ready() {}
    // Over the second, with nothing that looks at the slot.
    std::thread::sleep(Duration::from_millis(1100));
    let before = woken.0.load(Ordering::SeqCst);
    let is_on_its_way = slot.start_kept_restart();
    assert!(
        woken.0.load(Ordering::SeqCst) > before,
        "nothing woke the poll: {is_on_its_way}"
    );
    let (_, said) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(300),
    );
    let started = |event: &&SlotEvent| matches!(event, SlotEvent::Started { .. });
    assert_eq!(said.iter().filter(started).count(), 1, "{said:?}");
}

/// A plugin that asks with each activation has its next restart kept again after a kept one was started.
pub(crate) fn a_restart_asked_by_a_started_one_is_kept<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    install(&mut slot, load());
    load_scripted(&mut slot, 0, spec::trigger::AT_ACTIVATION, 0.5);
    while slot.try_next_event().is_some() {}
    let mut processor = slot.processor();
    let configure = slot.configure(narrower(setup)).expect("asked");
    slot.wait(configure).expect("configured");
    // The one done at once, whose activation asks for the next, which is kept.
    let (_, _) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(200),
    );
    assert!(slot.start_kept_restart());
    let (started, said) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(400),
    );
    assert_eq!(started, 1, "the next is kept: {said:?}");
    assert!(!slot.is_moving());
}

/// A move to another setup is no restart of the plugin's: one that it asks for right after is done at once.
pub(crate) fn a_restart_asked_after_a_configure_is_done_at_once<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    install(&mut slot, load());
    load_scripted(&mut slot, 0, spec::trigger::LATENCY_KNOB, 0.5);
    let mut processor = slot.processor();
    let configure = slot.configure(narrower(setup)).expect("asked");
    slot.wait(configure).expect("configured");
    while slot.try_next_event().is_some() {}
    knob(&slot, spec::id::TONE, 1.0);
    let (restarts, said) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(500),
    );
    assert_eq!(restarts, 1, "{said:?}");
}

/// A knob turned while no block runs is what the plugin restarts with.
pub(crate) fn a_knob_turned_with_no_block_is_what_the_plugin_restarts_with<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    _setup: &Setup,
) {
    install(&mut slot, load());
    load_scripted(&mut slot, 0, spec::trigger::LATENCY_KNOB, 0.5);
    // A processor that never plays.
    let _processor = slot.processor();
    while slot.try_next_event().is_some() {}
    knob(&slot, spec::id::TONE, 1.0);
    let latency = |slot: &PluginSlot<P>| {
        let active = slot.activation();
        active.map(|active| active.latency().get().get())
    };
    let start = Instant::now();
    while latency(&slot) != Some(spec::trigger::LATENCY_STEP as usize) {
        while slot.try_next_event().is_some() {}
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "the latency stayed {:?}",
            latency(&slot)
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A restart that a plugin asks for while another is on its way, which then fails, is done by the one that plays on.
pub(crate) fn a_restart_asked_as_a_replacement_fails_is_done<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    install(&mut slot, load());
    load_scripted(&mut slot, 0, spec::trigger::LATENCY_KNOB, 0.5);
    let mut processor = slot.processor();
    run(&mut processor, &setup.layout);
    while slot.try_next_event().is_some() {}
    // The blocks give the plugin the knob, and it asks: the slot has not heard it yet.
    knob(&slot, spec::id::TONE, 1.0);
    run(&mut processor, &setup.layout);
    run(&mut processor, &setup.layout);
    let none = Layout::default_for(&tutti_plugin_types::Ports::default());
    let wrong = Setup::new(SampleRate::HZ_44100, setup.max_block, none);
    let call = slot
        .replace(load(), wrong)
        .unwrap_or_else(|refused| panic!("{refused}"));
    assert!(
        slot.wait(call).is_err(),
        "a layout the plugin does not take"
    );
    let (_, said) = restarts(
        &mut slot,
        &mut processor,
        &setup.layout,
        Duration::from_millis(1500),
    );
    let latency = slot.activation().map(|active| active.latency().get().get());
    assert_eq!(
        latency,
        Some(spec::trigger::LATENCY_STEP as usize),
        "{said:?}"
    );
}

/// Where the plugin has a parameter for its bypass, that knob is all that says it, also with no
/// plugin there.
pub(crate) fn a_bypass_knob_turned_with_no_plugin_is_what_is_saved<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let mode = |saved: &SavedSlot| {
        let found = saved.params.iter().find(|p| p.id == id(spec::id::MODE));
        found.map(|p| p.value.get())
    };
    install(&mut slot, load());
    // With this in its state at its activation, the test plugin's `Mode` is its bypass.
    load_scripted(&mut slot, 0, spec::trigger::EXTRA_FLAGS, 0.5);
    let call = slot.configure(narrower(setup)).expect("asked");
    slot.wait(call).expect("configured");
    slot.set_bypass(true);
    assert_eq!(
        mode(&saved(&mut slot)),
        Some(1.0),
        "the knob has the bypass"
    );
    slot.set_bypass(false);
    let _ = saved(&mut slot);
    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");

    knob(&slot, spec::id::MODE, 1.0);
    let kept = saved(&mut slot);
    assert_eq!((kept.bypass, mode(&kept)), (None, Some(1.0)));
    install(&mut slot, load());
    assert_eq!(mode(&saved(&mut slot)), Some(1.0), "installed again");

    // Bypassed and not, with no plugin: the knob follows.
    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    slot.set_bypass(false);
    let off = saved(&mut slot);
    assert_eq!((off.bypass, mode(&off)), (None, Some(0.0)));
    slot.set_bypass(true);
    let on = saved(&mut slot);
    assert_eq!((on.bypass, mode(&on)), (None, Some(1.0)));

    // The save given to another instance, and to this slot's next.
    let call = slot.restore(&kept).expect("asked");
    slot.wait(call).expect("restored");
    install(&mut slot, load());
    let after = saved(&mut slot);
    assert_eq!((after.bypass, mode(&after)), (None, Some(1.0)));
}

/// A save asked while a plugin is on its way is answered with what plays after.
pub(crate) fn a_save_during_a_move_is_answered_after_it<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    // An empty slot, before it ever had a plugin.
    assert_eq!(saved(&mut slot).state, None);

    // The first load.
    let install = slot
        .install(load())
        .unwrap_or_else(|refused| panic!("{refused}"));
    let save = slot.save();
    let first = slot.wait(save).expect("saved");
    slot.wait(install).expect("installed");
    assert!(first.state.is_some(), "saved before the plugin was there");

    // A restart, and another instance.
    knob(&slot, spec::id::GAIN, 0.25);
    let configure = slot.configure(narrower(setup)).expect("asked");
    let save = slot.save();
    let after = slot.wait(save).expect("saved");
    slot.wait(configure).expect("configured");
    assert_eq!(gain_of(&after), Some(0.25));
    assert!(after.state.is_some());

    knob(&slot, spec::id::GAIN, 0.125);
    let replace = slot
        .install(load())
        .unwrap_or_else(|refused| panic!("{refused}"));
    let save = slot.save();
    let after = slot.wait(save).expect("saved");
    slot.wait(replace).expect("replaced");
    assert_eq!(gain_of(&after), Some(0.125));

    // A plugin that refuses.
    load_scripted(&mut slot, 0, spec::trigger::REFUSE_SAVE, 0.125);
    let save = slot.save();
    let error: SaveError = slot.wait(save).expect_err("refused");
    assert_eq!(gain_of(error.saved()), Some(0.125), "{error}");
    assert!(std::error::Error::source(&error).is_some());
    assert_eq!(gain_of(&error.into_saved()), Some(0.125));

    // With no plugin any more.
    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    assert_eq!(gain_of(&saved(&mut slot)), Some(0.125));
}

/// A save asked while another plugin is on its way is answered with that one, also when the
/// server of the one before ends meanwhile.
pub(crate) fn a_save_outlives_the_server_of_the_plugin_before(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let (old, new) = (server(), server());
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&old, &files, format));
    knob(&slot, spec::id::GAIN, 0.25);
    let replace = slot
        .replace(in_server(&new, &files, format), setup)
        .unwrap_or_else(|refused| panic!("{refused}"));
    let save = slot.save();
    old.kill();
    let start = Instant::now();
    while old.exit_status().is_none() {
        assert!(start.elapsed() < LIMIT, "the server did not end");
        std::thread::sleep(Duration::from_millis(2));
    }
    let saved = slot.wait(save).expect("the new one is asked");
    slot.wait(replace).expect("replaced");
    assert!(saved.state.is_some());
}

/// A value set in a server after a restart is not older than what the plugin got at an earlier
/// one with no block in between. The block between the two `configure`s is what arms it: it
/// brings the plugin what the first of them gave it.
pub(crate) fn a_value_set_after_a_restart_is_not_lost(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&server, &files, format));
    // A second instance, which is given every knob as it is activated.
    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    install(&mut slot, in_server(&server, &files, format));
    let mut processor = slot.processor();
    let call = slot.configure(narrower(&setup)).expect("asked");
    slot.wait(call).expect("configured");
    run(&mut processor, &setup.layout);
    knob(&slot, spec::id::TONE, 0.375);
    let call = slot.configure(setup.clone()).expect("asked");
    slot.wait(call).expect("configured");
    let saved = saved(&mut slot);
    let tone = saved.params.iter().find(|p| p.id == id(spec::id::TONE));
    assert_eq!(tone.map(|p| p.value.get()), Some(0.375));
}

/// A plugin that says only that its parameters' information changed has its values read again: a
/// range that moved reads as another value.
pub(crate) fn changed_information_has_the_values_read_again(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&server, &files, format));
    // Each block then has the plugin say it, with nothing loading and no values said to change.
    load_scripted(&mut slot, spec::script::CALL_HOST, spec::trigger::INFO, 0.5);
    // A save is answered behind every reading asked before it.
    let _ = saved(&mut slot);
    let _ = saved(&mut slot);
    while slot.try_next_event().is_some() {}
    let mut processor = slot.processor();
    run(&mut processor, &setup.layout);
    let is_info = |event: &SlotEvent| {
        matches!(
            event,
            SlotEvent::Notice(Notice::ParamsChanged {
                values: false,
                info: true
            })
        )
    };
    let mut events = said(&mut slot, is_info);
    let _ = saved(&mut slot);
    let _ = saved(&mut slot);
    while let Some(event) = slot.try_next_event() {
        events.push(event);
    }
    let is_read = |event: &SlotEvent| matches!(event, SlotEvent::ValuesRead);
    assert!(events.iter().any(is_read), "{events:?}");
}

/// A plugin that says its information changed as it is deactivated, and then does not activate
/// again: nothing of it is told of the plugin that comes after it.
pub(crate) fn a_gone_plugins_new_names_are_not_told() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let (notifiers, tick) = Notifiers::new();
    std::thread::spawn(move || tick.expect("a tick").run());
    let mut slot = PluginSlot::in_process(setup.clone(), &notifiers, test_host()).0;
    let load = || in_process(&files, Format::Clap, &test_host());
    install(&mut slot, load());
    let word = spec::script::CALL_HOST | spec::script::REFUSE_ACTIVATE;
    load_scripted(&mut slot, word, spec::trigger::INFO, 0.5);
    while slot.try_next_event().is_some() {}
    let call = slot.configure(narrower(&setup)).expect("asked");
    assert!(slot.wait(call).is_err(), "it does not activate");
    assert!(slot.is_empty());
    while slot.try_next_event().is_some() {}
    let call = slot.replace(load(), setup).expect("asked");
    slot.wait(call).expect("replaced");
    let mut told = Vec::new();
    while let Some(event) = slot.try_next_event() {
        told.push(event);
    }
    let is_of_names =
        |event: &SlotEvent| matches!(event, SlotEvent::Notice(Notice::ParamsChanged { .. }));
    assert!(!told.iter().any(is_of_names), "{told:?}");
}

/// A save of a plugin whose server is gone fails, with what the slot has.
pub(crate) fn a_save_of_a_dead_server_fails_with_what_is_known(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    for is_moving in [false, true] {
        let server = server();
        let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
        install(&mut slot, in_server(&server, &files, format));
        let known = saved(&mut slot);
        knob(&slot, spec::id::GAIN, 0.25);
        // In a move, the save is asked before the server goes, and waits for the move.
        let configure = is_moving.then(|| slot.configure(narrower(&setup)).expect("asked"));
        let waiting = is_moving.then(|| slot.save());
        server.kill();
        // A server killed a moment ago can still answer.
        let start = Instant::now();
        while server.exit_status().is_none() {
            assert!(start.elapsed() < LIMIT, "the server did not end");
            std::thread::sleep(Duration::from_millis(2));
        }
        let save = waiting.unwrap_or_else(|| slot.save());
        let error = slot.wait(save).expect_err("the server is gone");
        assert_eq!(error.error().kind(), ErrorKind::Gone, "{is_moving}");
        assert_eq!(gain_of(error.saved()), Some(0.25), "{is_moving}");
        assert_eq!(error.saved().state, known.state, "{is_moving}");
        if let Some(configure) = configure {
            let _ = slot.wait(configure);
        }
        // With the plugin gone, what is known is all there is.
        assert_eq!(gain_of(&saved(&mut slot)), Some(0.25));
        let mut from =
            PluginSlot::<Served>::from_saved(error.into_saved(), setup.clone(), notifiers());
        assert_eq!(gain_of(&saved(&mut from)), Some(0.25));
    }
}

/// A save of a plugin that hangs fails once its server is past the limit.
#[cfg(target_os = "linux")]
pub(crate) fn a_save_of_a_hung_server_fails(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let held = HeldServer::new();
    held.server.set_timeouts(
        Timeouts::new()
            .with_call(Duration::from_secs(1))
            .with_load(LIMIT),
    );
    let mut slot = PluginSlot::<Served>::new(setup, notifiers());
    install(&mut slot, in_server(&held.server, &files, format));
    knob(&slot, spec::id::GAIN, 0.25);
    held.stop();
    let save = slot.save();
    // The server is killed, and with it the process that was stopped.
    let error = slot.wait(save).expect_err("it hangs");
    assert_eq!(gain_of(error.saved()), Some(0.25), "{error}");
}

/// A save that a thread with a block of the slot waits for would never end.
pub(crate) fn a_save_is_not_waited_for_beside_a_block() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup, notifiers());
    install(&mut slot, in_server(&server, &files, Format::Clap));
    let mut processor = slot.processor();
    let playing = processor.try_begin().expect("a plugin");
    let save = slot.save();
    panics_saying("wait: this thread has a block of the slot", || {
        let _ = slot.wait(save);
    });
    drop(playing);
}

/// The names are there when the plugin is, and stay with none.
pub(crate) fn names_are_there_with_the_plugin<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    _: &Setup,
) {
    let gain = id(spec::id::GAIN);
    assert_eq!(slot.param_name(gain), None);
    let call = slot
        .install(load())
        .unwrap_or_else(|refused| panic!("{refused}"));
    started(&mut slot);
    assert_eq!(slot.param_name(gain), Some("Gain"));
    assert_eq!(slot.param_named("Gain"), Some(gain));
    assert_eq!(slot.param_named("No such"), None);
    answered(&mut slot, call).expect("installed");

    // The plugin says its parameters changed: the notice comes, and the names are still there.
    load_scripted(&mut slot, 0, spec::trigger::INFO, 0.5);
    said(&mut slot, |event| {
        matches!(
            event,
            SlotEvent::Notice(Notice::ParamsChanged { info: true, .. })
        )
    });
    assert_eq!(slot.param_name(gain), Some("Gain"));

    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    assert_eq!(slot.param_name(gain), Some("Gain"));
    let kept = saved(&mut slot);
    let named = kept.params.iter().find(|p| p.id == gain).expect("a knob");
    assert_eq!(named.name, "Gain");
}

/// A slot made from what was saved has the names, and the first of two that are alike.
pub(crate) fn a_saved_slot_has_the_names() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let param = |number, name: &str| SavedParam {
        id: id(number),
        name: name.to_owned(),
        value: n(0.5),
        is_newer: false,
    };
    let kept = SavedSlot {
        params: vec![param(7, "Level"), param(3, "Level"), param(5, "Tone")],
        ..SavedSlot::default()
    };
    let slot = PluginSlot::<Served>::from_saved(kept, setup, notifiers());
    assert_eq!(slot.param_named("Level"), Some(id(7)));
    assert_eq!(slot.param_name(id(3)), Some("Level"));
    assert_eq!(slot.param_named("Tone"), Some(id(5)));
}

/// What the state of `saved` records the plugin was last told of the track's name: its first four
/// bytes and its length.
pub(crate) fn told_track(saved: &SavedSlot) -> Option<(u32, f64)> {
    let state = saved.state.as_ref().expect("a state");
    // CLAP's plugin is told, and in VST 3 the controller, which has a state of its own.
    [Some(&state.component), state.controller.as_ref()]
        .into_iter()
        .flatten()
        .filter_map(|bytes| transcript::parse(bytes).ok())
        .find_map(|plugin| {
            let name = plugin.records.iter().rfind(|r| r.kind == Kind::TrackName);
            name.map(|r| (r.id, r.value))
        })
}

const LEAD: (u32, f64) = (u32::from_le_bytes(*b"Lead"), 4.0);

fn lead() -> TrackInfo {
    TrackInfo {
        name: Some("Lead".to_owned()),
        ..TrackInfo::default()
    }
}

/// The bypass and the track go with what is saved, to another slot and another instance, and a
/// save that has neither leaves what is set.
pub(crate) fn the_bypass_and_the_track_are_saved<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    _: &Setup,
) {
    install(&mut slot, load());
    let nothing_set = saved(&mut slot);
    assert_eq!((nothing_set.bypass, &nothing_set.track_name), (None, &None));
    slot.set_bypass(true);
    slot.set_track(&lead());
    let kept = saved(&mut slot);
    // A plugin that has a knob for its bypass keeps it there.
    let has_knob = kept.bypass.is_none();
    if !has_knob {
        assert_eq!(kept.bypass, Some(true));
    }
    assert_eq!(kept.track_name.as_deref(), Some("Lead"));
    assert_eq!(told_track(&kept), Some(LEAD));
    let written = serde_json::to_string(&kept).expect("written");
    let read: SavedSlot = serde_json::from_str(&written).expect("read");
    assert_eq!(read, kept);

    // A save that has neither, over what is set.
    let call = slot.restore(&nothing_set).expect("asked");
    slot.wait(call).expect("restored");
    let after = saved(&mut slot);
    assert_eq!(after.bypass, kept.bypass);
    assert_eq!(after.track_name.as_deref(), Some("Lead"));

    // Another instance, then the saved one given to a plugin that had none.
    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    let call = slot.restore(&nothing_set).expect("asked");
    slot.wait(call).expect("restored");
    let call = slot.restore(&read).expect("asked");
    slot.wait(call).expect("restored");
    install(&mut slot, load());
    let after = saved(&mut slot);
    assert_eq!(after.bypass, kept.bypass);
    assert_eq!(told_track(&after), Some(LEAD));
}

/// A slot made from what was saved gives its first plugin the bypass and the track.
pub(crate) fn a_saved_bypass_and_track_reach_a_new_slot() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&server, &files, Format::Clap));
    slot.set_bypass(true);
    slot.set_track(&lead());
    let kept = saved(&mut slot);
    assert_eq!(kept.bypass, Some(true), "this plugin has no knob for it");
    let mut again = PluginSlot::<Served>::from_saved(kept, setup, notifiers());
    assert_eq!(again.to_saved().bypass, Some(true));
    install(&mut again, in_server(&server, &files, Format::Clap));
    let after = saved(&mut again);
    assert_eq!(after.bypass, Some(true));
    assert_eq!(told_track(&after), Some(LEAD));

    // Restored into slots that were told neither: one with a plugin, one without.
    let kept = after;
    for has_plugin in [true, false] {
        let setup = again.setup().clone();
        let mut other = PluginSlot::<Served>::new(setup, notifiers());
        if has_plugin {
            install(&mut other, in_server(&server, &files, Format::Clap));
        }
        let call = other.restore(&kept).expect("asked");
        other.wait(call).expect("restored");
        if !has_plugin {
            install(&mut other, in_server(&server, &files, Format::Clap));
        }
        let told = saved(&mut other);
        assert_eq!(told.bypass, Some(true), "{has_plugin}");
        assert_eq!(told_track(&told), Some(LEAD), "{has_plugin}");
    }
}

/// With nothing rendering, an install into an empty slot that has a processor is answered, and so
/// is a save.
pub(crate) fn an_empty_slot_with_a_processor_needs_no_block<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let mut idle = slot.processor();
    let call = slot
        .install(load())
        .unwrap_or_else(|refused| panic!("{refused}"));
    let save = slot.save();
    answered(&mut slot, save).expect("saved");
    answered(&mut slot, call).expect("installed");

    // One that has played the empty slot.
    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    let mut idle_after = slot.processor();
    run(&mut idle, &setup.layout);
    run(&mut idle_after, &setup.layout);
    let call = slot
        .install(load())
        .unwrap_or_else(|refused| panic!("{refused}"));
    let save = slot.save();
    answered(&mut slot, save).expect("saved");
    answered(&mut slot, call).expect("installed");
}

struct Unpark(std::thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// With the renderer gone, being woken and polling for events is enough to have a move and the
/// save behind it answered.
pub(crate) fn polling_for_events_answers_every_call<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    install(&mut slot, load());
    let mut processor = slot.processor();
    run(&mut processor, &setup.layout);
    knob(&slot, spec::id::GAIN, 0.25);
    let configure = slot.configure(narrower(setup)).expect("asked");
    let save = slot.save();
    drop(processor);
    let mut waiting = vec![configure.id(), save.id()];
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut context = Context::from_waker(&waker);
    let start = Instant::now();
    while !waiting.is_empty() {
        match slot.poll_next_event(&mut context) {
            Poll::Ready(SlotEvent::Answered { call }) => waiting.retain(|&id| id != call),
            Poll::Ready(_) => {}
            Poll::Pending => std::thread::park_timeout(LIMIT),
        }
        assert!(start.elapsed() < LIMIT, "never answered: {waiting:?}");
    }
    let mut configure = configure;
    let mut save = save;
    slot.try_wait(&mut configure).expect("configured");
    let after = slot.try_wait(&mut save).expect("saved");
    assert_eq!(gain_of(&after), Some(0.25));
}

/// Whether a process with `program` in its command line runs.
#[cfg(target_os = "linux")]
fn runs(program: &Path) -> bool {
    std::fs::read_dir("/proc")
        .expect("the processes")
        .filter_map(Result::ok)
        .any(|entry| {
            std::fs::read(entry.path().join("cmdline"))
                .is_ok_and(|line| line.starts_with(program.as_os_str().as_encoded_bytes()))
        })
}

/// The server's program under a name of its own, to find its process by.
#[cfg(target_os = "linux")]
fn own_server() -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::tempdir().expect("a directory");
    let link = directory.path().join("loaded-server");
    std::os::unix::fs::symlink(server_path(), &link).expect("a link");
    (directory, link)
}

#[cfg(target_os = "linux")]
fn is_gone(program: &Path) -> bool {
    let start = Instant::now();
    while runs(program) {
        if start.elapsed() > Duration::from_secs(5) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

/// One call starts a server, loads a plugin and has its ports; a failure leaves no server.
pub(crate) fn load_gives_a_server_and_a_plugin(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let timeouts = Timeouts::new().with_spawn(LIMIT).with_load(LIMIT);
    let loaded = tutti_plugin_client::load(
        server_path(),
        source(&files, format),
        &test_host(),
        timeouts,
    )
    .wait()
    .expect("loaded");
    assert_eq!(Layout::default_for(&loaded.ports), setup.layout);
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, (loaded.plugin, loaded.reports));
    drop(slot);
    drop(loaded.server);

    let no_program = tutti_plugin_client::load(
        "/no/such/program",
        source(&files, format),
        &test_host(),
        timeouts,
    )
    .wait();
    assert_eq!(
        no_program.expect_err("no program").kind(),
        ErrorKind::NotFound
    );
}

#[cfg(target_os = "linux")]
pub(crate) fn a_load_that_fails_leaves_no_server() {
    let timeouts = Timeouts::new()
        .with_spawn(LIMIT)
        .with_load(Duration::from_secs(1));
    let (_directory, program) = own_server();
    let none = tutti_plugin_client::load(&program, "/no/such.clap", &test_host(), timeouts).wait();
    assert!(none.is_err(), "no plugin");
    assert!(is_gone(&program), "no plugin");

    let fault = PluginFiles::fault("hang");
    let hangs = source_of_fault(&fault);
    let hung = tutti_plugin_client::load(&program, hangs.clone(), &test_host(), timeouts).wait();
    let server = Server::spawn(&program, timeouts).wait().expect("a server");
    let as_alone = server.load(hangs.clone(), &test_host()).wait();
    let hung = hung.expect_err("it hangs");
    let as_alone = as_alone.map(drop).expect_err("it hangs");
    assert_eq!(hung.kind(), as_alone.kind(), "{hung}; {as_alone}");
    drop(server);
    assert!(is_gone(&program), "a plugin that hangs");

    let patient = timeouts.with_load(LIMIT);
    let mut reply = tutti_plugin_client::load(&program, hangs, &test_host(), patient);
    let start = Instant::now();
    // Until it is loading.
    while start.elapsed() < Duration::from_millis(500) {
        assert!(reply.try_wait().is_err(), "it hangs");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(runs(&program), "the server was started");
    drop(reply);
    assert!(is_gone(&program), "a dropped reply");
}

#[cfg(target_os = "linux")]
fn source_of_fault(fault: &PluginFiles) -> PluginSource {
    let id = PluginId::Clap(ClapId::new("tutti.fault".to_owned()).expect("an id"));
    PluginSource::new(fault.file(Format::Clap)).with_id(id)
}
