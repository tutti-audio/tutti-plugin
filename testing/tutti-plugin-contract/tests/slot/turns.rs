//! What a block does to a slot while the control side does something else, and what the slot does
//! between two blocks: one knob value reaches the plugin by one way, and no call waits for a
//! block.

use std::num::NonZeroU32;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;

use tutti_events::Timed;
use tutti_midi1::U7;
use tutti_midi1::channel_voice::{Message, NoteNumber};
use tutti_midi1::control_change::ControllerNumber;
use tutti_param::Controls;
use tutti_plugin_slot::{Gap, SlotBlock};
use tutti_plugin_types::{ErrorKind, Event, Notice, ProcessStatus, PushErrorKind, TrackInfo};
use tutti_shared_plugin::transcript::Kind;
use tutti_units::{Losses, Samples, Tail, Velocity};

use super::*;

/// `Gain` in dB at a normalized value of its knob, which the test plugin writes to its outputs in
/// [`level`].
fn db(value: f64) -> f32 {
    (-12.0 + 12.0 * value) as f32
}

fn is_level(heard: f32, value: f64) -> bool {
    (heard - db(value)).abs() < 1.0e-3
}

/// The first channel of the main output of what `run` makes of the buffers of one block.
pub(crate) fn output(
    layout: &Layout,
    run: impl FnOnce(Process<'_, '_, '_, f32>, &mut Output),
) -> Vec<f32> {
    let silence = [0.0_f32; FRAMES * 8];
    let inputs: Vec<_> = layout
        .inputs()
        .iter()
        .flatten()
        .map(|map| {
            let length = FRAMES * map.channels().count();
            Planes::new(&silence[..length], map.channels()).expect("planes")
        })
        .collect();
    let mut audio: Vec<_> = layout
        .outputs()
        .iter()
        .flatten()
        .map(|map| {
            (
                vec![0.0_f32; FRAMES * map.channels().count()],
                map.channels(),
            )
        })
        .collect();
    let mut outputs: Vec<_> = audio
        .iter_mut()
        .map(|(samples, channels)| PlanesMut::new(samples, *channels).expect("planes"))
        .collect();
    let mut out = Output::new(&Capacity::default());
    let block = Process::new(Samples::new(FRAMES))
        .audio_in(&inputs)
        .audio_out(&mut outputs);
    run(block, &mut out);
    audio[0].0[..FRAMES].to_vec()
}

fn run_block<P: Instance>(playing: SlotBlock<'_, P, f32>, layout: &Layout) -> Vec<f32> {
    output(layout, |block, out| {
        playing
            .process_deadline(block, Instant::now() + LIMIT, out)
            .expect("a block");
    })
}

/// One block on a thread of its own: what it sounds like, or why it is a gap.
fn sound<P: Instance>(
    processor: &mut SlotProcessor<P, f32>,
    layout: &Layout,
) -> (Option<Away>, Vec<f32>) {
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let mut away = None;
            let heard = match processor.try_begin() {
                Ok(playing) => run_block(playing, layout),
                Err(gap) => {
                    away = Some(gap.away());
                    output(layout, |block, _| {
                        gap.fill(block.audio_out);
                    })
                }
            };
            (away, heard)
        });
        audio.join().expect("a block")
    })
}

/// The last sample of a block of the plugin, past every fade.
fn plays_at<P: Instance>(processor: &mut SlotProcessor<P, f32>, layout: &Layout) -> f32 {
    let mut last = 0.0;
    for _ in 0..4 {
        let (away, heard) = sound(processor, layout);
        assert_eq!(away, None, "a plugin plays");
        last = heard[FRAMES - 1];
    }
    last
}

/// What the block does when it is let go.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    Play,
    Drop,
}

/// Runs `meanwhile` while the audio thread has a block, which it then plays or drops. It lets go
/// by itself after a while, so that a call that waits for it ends, late.
fn during_a_block<P: Instance, R>(
    processor: &mut SlotProcessor<P, f32>,
    layout: &Layout,
    then: Then,
    meanwhile: impl FnOnce() -> R,
) -> R {
    let (has_begun, begun) = mpsc::channel();
    let (let_go, may_go) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let playing = processor.try_begin().expect("a plugin");
            has_begun.send(()).expect("the test waits");
            let _ = may_go.recv_timeout(Duration::from_secs(20));
            if then == Then::Play {
                run_block(playing, layout);
            }
        });
        begun.recv().expect("a block");
        let started = Instant::now();
        let found = meanwhile();
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "a call waited for the block"
        );
        drop(let_go);
        found
    })
}

/// Takes the slot forward for a while, and gives what it said.
fn go_on<P: Instance>(slot: &mut PluginSlot<P>) -> Vec<SlotEvent> {
    let mut said = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(200) {
        said.extend(std::iter::from_fn(|| slot.try_next_event()));
        std::thread::sleep(Duration::from_millis(5));
    }
    said
}

fn knob_value<P: Instance>(slot: &PluginSlot<P>, param: u32) -> f64 {
    let knob = slot.params().param(id(param)).expect("a knob");
    knob.load().get()
}

/// A loaded slot whose plugin writes its gain to its outputs, and its processor.
fn levelled<P: Instance>(
    slot: &mut PluginSlot<P>,
    load: &mut dyn FnMut() -> P,
) -> SlotProcessor<P, f32> {
    install(slot, load());
    let call = slot
        .restore(&SavedSlot {
            state: Some(level()),
            ..SavedSlot::default()
        })
        .expect("asked");
    slot.wait(call).expect("restored");
    go_on(slot);
    slot.processor()
}

pub(crate) fn a_knob_turned_while_a_block_runs_wins<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut processor = levelled(&mut slot, &mut load);
    knob(&slot, spec::id::GAIN, 0.25);
    assert!(is_level(plays_at(&mut processor, layout), 0.25));
    knob(&slot, spec::id::GAIN, 0.5);
    // The block has 0.5 on its way. The control side looks, and is not to get ahead of it.
    during_a_block(&mut processor, layout, Then::Play, || {
        knob(&slot, spec::id::GAIN, 0.75);
        go_on(&mut slot);
    });
    go_on(&mut slot);
    let heard = plays_at(&mut processor, layout);
    assert!(is_level(heard, 0.75), "the plugin plays {heard} dB");
    assert_eq!(knob_value(&slot, spec::id::GAIN), 0.75);
}

/// A plugin in the slot under `script`, whose reading the slot asks for while a block has a turn
/// of `Gain` on its way: 0.25 at first, then `turn`. Returns the processor once all is answered.
/// A [`levelled`] slot whose plugin follows `script`, with its gain at 0.25.
fn scripted<P: Instance>(
    slot: &mut PluginSlot<P>,
    load: &mut dyn FnMut() -> P,
    layout: &Layout,
    script: u8,
) -> SlotProcessor<P, f32> {
    let mut processor = levelled(slot, load);
    // The script comes by a state, which every part of the plugin is given.
    let scripted = State::new(transcript::encode(&Saved {
        word: spec::script::LEVEL,
        values: [0.25, 0.0, 0.0, 0.0, f64::from(script) / 255.0, 0.5],
        ..Saved::default()
    }));
    let call = slot
        .restore(&SavedSlot {
            state: Some(scripted),
            ..SavedSlot::default()
        })
        .expect("asked");
    slot.wait(call).expect("restored");
    go_on(slot);
    plays_at(&mut processor, layout);
    go_on(slot);
    processor
}

fn asked_while_a_turn_is_on_its_way<P: Instance>(
    slot: &mut PluginSlot<P>,
    load: &mut dyn FnMut() -> P,
    layout: &Layout,
    script: u8,
    turn: f64,
) -> SlotProcessor<P, f32> {
    let mut processor = scripted(slot, load, layout, script);
    knob(slot, spec::id::GAIN, turn);
    during_a_block(&mut processor, layout, Then::Play, || {
        // The plugin says at the track that its values changed, which the slot then reads.
        slot.set_track(&TrackInfo::default());
        go_on(slot);
    });
    go_on(slot);
    plays_at(&mut processor, layout);
    go_on(slot);
    processor
}

/// The reading right after a block may still have the value from before it, as an Audio Unit in a
/// process of its own has for a moment. It does not undo the turn the block carried.
pub(crate) fn a_reading_from_before_a_block_does_not_undo_its_turn<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let script = spec::trigger::STALE_GAIN;
    let mut processor = asked_while_a_turn_is_on_its_way(&mut slot, &mut load, layout, script, 0.5);
    assert_eq!(knob_value(&slot, spec::id::GAIN), 0.5);
    assert!(is_level(plays_at(&mut processor, layout), 0.5));
}

/// A plugin that changes a value of its own while a block carries the app's: only a reading after
/// the block says which of the two it has.
pub(crate) fn a_value_the_plugin_changes_in_its_block_is_read_after_it<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let script = spec::trigger::OWN_GAIN;
    let mut processor = asked_while_a_turn_is_on_its_way(&mut slot, &mut load, layout, script, 0.5);
    assert_eq!(knob_value(&slot, spec::id::GAIN), 0.125);
    assert!(is_level(plays_at(&mut processor, layout), 0.125));
}

/// Waits until all that the plugin said before this call is here to be read.
pub(crate) trait CatchUp {
    fn catch_up(&mut self);
}

/// A plugin in this process has said it as its own call returns.
impl CatchUp for tutti_plugin_host::Controller {
    fn catch_up(&mut self) {}
}

/// A server answers in order, so its answer to this comes after.
impl CatchUp for tutti_plugin_client::Controller {
    fn catch_up(&mut self) {
        self.value(id(spec::id::GAIN)).wait().expect("a value");
    }
}

/// A reading asked before a block took a turn, and answered after it played, has the value from
/// before. It is asked again, and does not set the knob back.
pub(crate) fn a_reading_asked_before_a_block_took_a_turn_does_not_undo_it<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) where
    P::Controller: CatchUp,
{
    let layout = &setup.layout;
    let script = spec::trigger::VALUES_AT_TRACK;
    let mut processor = scripted(&mut slot, &mut load, layout, script);
    knob(&slot, spec::id::GAIN, 0.5);
    during_a_block(&mut processor, layout, Then::Play, || {
        slot.set_track(&TrackInfo::default());
        slot.instance_mut().expect("a plugin").catch_up();
        // The slot reads that the values changed, and asks for them.
        slot.try_next_event();
        slot.instance_mut().expect("a plugin").catch_up();
    });
    go_on(&mut slot);
    assert_eq!(knob_value(&slot, spec::id::GAIN), 0.5);
    assert!(is_level(plays_at(&mut processor, layout), 0.5));
    go_on(&mut slot);
    // No block takes a value now, so the asking is over.
    let said = go_on(&mut slot);
    assert!(said.is_empty(), "the slot goes on saying {said:?}");
}

pub(crate) fn a_later_turn_wins_over_a_set_not_yet_answered<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut processor = levelled(&mut slot, &mut load);
    plays_at(&mut processor, layout);
    for _ in 0..20 {
        knob(&slot, spec::id::GAIN, 0.25);
        // The control side gives it, and a plugin in a server has not answered when the block
        // sends the next one.
        while slot.try_next_event().is_some() {}
        knob(&slot, spec::id::GAIN, 0.75);
        let heard = plays_at(&mut processor, layout);
        assert!(is_level(heard, 0.75), "the plugin plays {heard} dB");
    }
    go_on(&mut slot);
    assert!(is_level(plays_at(&mut processor, layout), 0.75));
    assert_eq!(knob_value(&slot, spec::id::GAIN), 0.75);
}

/// With no block to follow a dropped one, the control side gives what it took: a VST 3 plugin's
/// controller has a set value at once.
pub(crate) fn a_block_that_is_dropped_loses_no_value() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Vst3);
    let layout = &setup.layout;
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    let mut load = || in_server(&server, &files, Format::Vst3);
    let mut processor = levelled(&mut slot, &mut load);
    plays_at(&mut processor, layout);
    knob(&slot, spec::id::GAIN, 0.25);
    during_a_block(&mut processor, layout, Then::Drop, || {});
    go_on(&mut slot);
    let value = slot
        .instance_mut()
        .expect("a plugin")
        .value(id(spec::id::GAIN))
        .wait()
        .expect("a value");
    assert_eq!(value, n(0.25));

    // And the next block, where one follows.
    knob(&slot, spec::id::GAIN, 0.75);
    during_a_block(&mut processor, layout, Then::Drop, || {});
    assert!(is_level(plays_at(&mut processor, layout), 0.75));
}

pub(crate) fn an_app_that_turns_a_knob_without_pause_reaches_the_plugin<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut processor = levelled(&mut slot, &mut load);
    knob(&slot, spec::id::GAIN, 0.25);
    plays_at(&mut processor, layout);
    let is_done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let mut changes = 0;
            let mut last = db(0.25);
            let start = Instant::now();
            while changes < 20 && start.elapsed() < LIMIT {
                if let Ok(playing) = processor.try_begin() {
                    let heard = run_block(playing, layout)[FRAMES - 1];
                    if (heard - last).abs() > 1.0 {
                        changes += 1;
                        last = heard;
                    }
                }
            }
            is_done.store(true, Ordering::Release);
            changes
        });
        // Every turn and every look holds the knobs' lock for a moment. Only blocks give the
        // values here.
        let start = Instant::now();
        while !is_done.load(Ordering::Acquire) {
            let half = start.elapsed().as_millis() / 5 % 2;
            knob(&slot, spec::id::GAIN, if half == 0 { 0.25 } else { 0.75 });
            std::hint::black_box(slot.to_saved());
        }
        assert_eq!(
            audio.join().expect("blocks"),
            20,
            "the plugin was not reached"
        );
    });
}

pub(crate) fn the_knob_and_the_plugin_agree_after_both_move<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut processor = levelled(&mut slot, &mut load);
    plays_at(&mut processor, layout);
    let edit = f64::from(spec::trigger::EDIT_GESTURE) / 255.0;
    let agree = |slot: &mut PluginSlot<P>, processor: &mut SlotProcessor<P, f32>| {
        for _ in 0..3 {
            go_on(slot);
            plays_at(processor, layout);
        }
        let (knob, heard) = (
            knob_value(slot, spec::id::GAIN),
            plays_at(processor, layout),
        );
        assert!(
            is_level(heard, knob),
            "the knob has {knob} and the plugin plays {heard} dB"
        );
    };
    // The same block.
    knob(&slot, spec::id::SCRIPT, edit);
    knob(&slot, spec::id::GAIN, 0.75);
    agree(&mut slot, &mut processor);
    // Turned while the block that makes the plugin edit runs.
    knob(&slot, spec::id::SCRIPT, 0.0);
    agree(&mut slot, &mut processor);
    knob(&slot, spec::id::SCRIPT, edit);
    during_a_block(&mut processor, layout, Then::Play, || {
        knob(&slot, spec::id::GAIN, 0.875);
        go_on(&mut slot);
    });
    agree(&mut slot, &mut processor);
}

/// The plugin itself keeps what it was set and had not taken when it is deactivated. A knob
/// turned while it is activated again stays turned, and goes over that.
pub(crate) fn a_knob_outlasts_the_plugin_being_activated_again<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut processor = levelled(&mut slot, &mut load);
    plays_at(&mut processor, layout);
    // Given by the control side, and no block to take it before the deactivation.
    knob(&slot, spec::id::GAIN, 0.25);
    go_on(&mut slot);
    let call = slot.configure(setup.clone()).expect("asked");
    slot.wait(call).expect("configured");
    let heard = plays_at(&mut processor, layout);
    assert!(is_level(heard, 0.25), "the plugin plays {heard} dB");

    knob(&slot, spec::id::GAIN, 0.5);
    go_on(&mut slot);
    let call = slot.configure(setup.clone()).expect("asked");
    // Far enough for a plugin in a server to be between its two activations.
    let _ = slot.try_next_event();
    knob(&slot, spec::id::GAIN, 0.75);
    slot.wait(call).expect("configured");
    go_on(&mut slot);
    let heard = plays_at(&mut processor, layout);
    assert!(is_level(heard, 0.75), "the plugin plays {heard} dB");
    assert_eq!(knob_value(&slot, spec::id::GAIN), 0.75);
}

/// Saves the slot with its knob at `value`.
fn saved_at<P: Instance>(
    slot: &mut PluginSlot<P>,
    processor: &mut SlotProcessor<P, f32>,
    layout: &Layout,
    value: f64,
) -> SavedSlot {
    knob(slot, spec::id::GAIN, value);
    plays_at(processor, layout);
    go_on(slot);
    let call = slot.save();
    slot.wait(call).expect("saved")
}

/// The slot's knob, its plugin's sound and its plugin's saved state all say `value`.
fn is_at<P: Instance>(
    slot: &mut PluginSlot<P>,
    processor: &mut SlotProcessor<P, f32>,
    layout: &Layout,
    value: f64,
) {
    go_on(slot);
    let heard = plays_at(processor, layout);
    assert!(is_level(heard, value), "the plugin plays {heard} dB");
    go_on(slot);
    assert_eq!(knob_value(slot, spec::id::GAIN), value);
    assert_eq!(saved_value(slot, spec::id::GAIN), value);
}

/// What a block was given and did not play, a knob and a pushed change, is not in the next one:
/// what was turned after is newer.
pub(crate) fn a_dropped_block_leaves_nothing_for_the_next<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut processor = levelled(&mut slot, &mut load);
    knob(&slot, spec::id::GAIN, 0.25);
    drop(processor.try_begin().expect("a plugin"));
    knob(&slot, spec::id::GAIN, 0.75);
    is_at(&mut slot, &mut processor, layout, 0.75);

    let mut playing = processor.try_begin().expect("a plugin");
    let change = ParamChange {
        id: id(spec::id::GAIN),
        value: n(0.25),
    };
    playing
        .push_param(Timed::new(Samples::ZERO, change))
        .expect("room");
    drop(playing);
    let heard = plays_at(&mut processor, layout);
    assert!(is_level(heard, 0.75), "the plugin plays {heard} dB");
}

/// A restore goes over a knob turned before it, also one that a block took and dropped, or has
/// still: the restore then waits for that block. A knob turned after it goes over it.
pub(crate) fn a_restore_goes_over_what_a_block_has<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut processor = levelled(&mut slot, &mut load);
    let saved = saved_at(&mut slot, &mut processor, layout, 0.75);

    // Whether or not the control side has given the dropped value since.
    for is_given_since in [false, true] {
        knob(&slot, spec::id::GAIN, 0.25);
        drop(processor.try_begin().expect("a plugin"));
        if is_given_since {
            go_on(&mut slot);
        }
        let call = slot.restore(&saved).expect("asked");
        // A block before the slot has read what the restore left.
        sound(&mut processor, layout);
        slot.wait(call).expect("restored");
        is_at(&mut slot, &mut processor, layout, 0.75);
    }

    for then in [Then::Play, Then::Drop] {
        for is_turned_after in [false, true] {
            knob(&slot, spec::id::GAIN, 0.25);
            let mut call = during_a_block(&mut processor, layout, then, || {
                // Turned again after the block took it, and still before the restore.
                knob(&slot, spec::id::GAIN, 0.5);
                let mut call = slot.restore(&saved).expect("asked");
                go_on(&mut slot);
                assert!(slot.is_moving(), "it did not wait for the block");
                assert!(matches!(
                    slot.try_wait(&mut call),
                    Err(TryWaitError::Pending)
                ));
                if is_turned_after {
                    knob(&slot, spec::id::GAIN, 1.0);
                }
                call
            });
            slot.wait_while_moving().expect("no block now");
            go_on(&mut slot);
            slot.try_wait(&mut call).expect("restored");
            let value = if is_turned_after { 1.0 } else { 0.75 };
            is_at(&mut slot, &mut processor, layout, value);
        }
    }
}

/// A plugin that is removed leaves its knobs, and the next instance goes on from them. It waits
/// for a block that has the plugin.
pub(crate) fn a_removed_plugin_leaves_its_knobs<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut processor = levelled(&mut slot, &mut load);
    saved_at(&mut slot, &mut processor, layout, 0.75);
    knob(&slot, spec::id::GAIN, 0.25);

    let mut call = during_a_block(&mut processor, layout, Then::Play, || {
        let mut call = slot.remove().expect("asked");
        go_on(&mut slot);
        assert!(slot.is_moving(), "it did not wait for the block");
        assert!(matches!(
            slot.try_wait(&mut call),
            Err(TryWaitError::Pending)
        ));
        call
    });
    slot.wait_while_moving().expect("no block now");
    slot.try_wait(&mut call).expect("removed");
    assert!(slot.is_empty());
    let (away, _) = sound(&mut processor, layout);
    assert_eq!(away, Some(Away::Empty));
    assert_eq!(knob_value(&slot, spec::id::GAIN), 0.25);

    install(&mut slot, load());
    is_at(&mut slot, &mut processor, layout, 0.25);
    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    let call = slot.remove().expect("with no plugin");
    slot.wait(call).expect("nothing to do");
}

pub(crate) fn a_block_does_not_stop_the_control_side<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut processor = levelled(&mut slot, &mut load);
    plays_at(&mut processor, layout);
    let (mut call, said) = during_a_block(&mut processor, layout, Then::Play, || {
        let mut call = slot.install(load()).map_err(|_| ()).expect("asked");
        let mut said = Vec::new();
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(500) {
            assert!(
                matches!(slot.try_wait(&mut call), Err(TryWaitError::Pending)),
                "it took over during a block"
            );
            said.extend(slot.try_next_event());
        }
        (call, said)
    });
    assert!(said.is_empty(), "{said:?}");
    let start = Instant::now();
    loop {
        match slot.try_wait(&mut call) {
            Ok(()) => break,
            Err(TryWaitError::Pending) => assert!(start.elapsed() < LIMIT, "never answered"),
            Err(TryWaitError::Failed(error)) => panic!("{error}"),
        }
    }
    panics_saying("try_wait: the answer of this call was taken", || {
        let _ = slot.try_wait(&mut call);
    });
    assert!(
        go_on(&mut slot)
            .iter()
            .any(|event| matches!(event, SlotEvent::Started { latency: None }))
    );
    plays_at(&mut processor, layout);
}

/// The thread that has the block would wait for itself.
pub(crate) fn the_thread_with_the_block_is_told() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&server, &files, Format::Clap));
    assert!(!slot.is_empty());
    let mut processor = slot.processor();
    let playing = processor.try_begin().expect("a plugin");
    let call = slot
        .install(in_server(&server, &files, Format::Clap))
        .expect("asked");
    panics_saying("wait: this thread has a block of the slot", || {
        let _ = slot.wait(call);
    });
    let error = slot.wait_while_moving().expect_err("it would never end");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    go_on(&mut slot);
    assert!(slot.is_moving(), "it took over during a block");
    drop(playing);
    slot.wait_while_moving().expect("no block now");

    // The end of a plugin is said, and the slot dropped, during a block.
    let playing = processor.try_begin().expect("a plugin");
    server.kill();
    let start = Instant::now();
    while !go_on(&mut slot)
        .iter()
        .any(|event| matches!(event, SlotEvent::Ended(_)))
    {
        assert!(start.elapsed() < LIMIT, "the end was not said");
    }
    assert!(slot.is_empty());
    drop(slot);
    drop(playing);
    assert_eq!(
        processor.try_begin().map(|_| ()).map_err(|gap| gap.away()),
        Err(Away::Empty)
    );
}

pub(crate) fn the_old_plugin_plays_until_the_new_one_is_ready<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut processor = levelled(&mut slot, &mut load);
    knob(&slot, spec::id::GAIN, 0.25);
    plays_at(&mut processor, layout);

    // The same plugin again: it gets the state, and what is turned meanwhile.
    let mut call = slot.install(load()).map_err(|_| ()).expect("asked");
    knob(&slot, spec::id::GAIN, 0.75);
    let start = Instant::now();
    loop {
        let (away, heard) = sound(&mut processor, layout);
        assert_eq!(away, None, "a gap during an install");
        assert!(heard[FRAMES - 1] < -1.0, "silence during an install");
        match slot.try_wait(&mut call) {
            Ok(()) => break,
            Err(TryWaitError::Pending) => assert!(start.elapsed() < LIMIT, "never answered"),
            Err(TryWaitError::Failed(error)) => panic!("{error}"),
        }
    }
    go_on(&mut slot);
    let heard = plays_at(&mut processor, layout);
    assert!(is_level(heard, 0.75), "the new one plays {heard} dB");

    // Another in its place, of the same ports: the processor stays.
    let mut call = slot
        .replace(load(), setup.clone())
        .map_err(|_| ())
        .expect("asked");
    let start = Instant::now();
    loop {
        let (away, _) = sound(&mut processor, layout);
        assert_eq!(away, None, "a gap during a replace");
        match slot.try_wait(&mut call) {
            Ok(()) => break,
            Err(TryWaitError::Pending) => assert!(start.elapsed() < LIMIT, "never answered"),
            Err(TryWaitError::Failed(error)) => panic!("{error}"),
        }
    }
    let said = go_on(&mut slot);
    assert!(
        said.iter()
            .any(|event| matches!(event, SlotEvent::ParamsReplaced)),
        "{said:?}"
    );
    assert!(
        !said
            .iter()
            .any(|event| matches!(event, SlotEvent::NeedsNewProcessor)),
        "{said:?}"
    );
    plays_at(&mut processor, layout);
}

/// What was heard of a plugin fades out after it, and a new processor goes on where the last one
/// was.
pub(crate) fn a_plugin_comes_and_goes_with_a_fade() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let layout = &setup.layout;
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    let mut load = || in_server(&server, &files, Format::Clap);
    let mut processor = levelled(&mut slot, &mut load);
    let full = plays_at(&mut processor, layout);

    // Another in its place plays nothing with no input: what the last one played fades into it.
    let call = slot.replace(load(), setup.clone()).expect("asked");
    slot.wait(call).expect("replaced");
    let (away, first) = sound(&mut processor, layout);
    assert_eq!(away, None);
    assert!(first[0].abs() > full.abs() / 2.0, "a jump: {first:?}");
    assert!(first[FRAMES - 1].abs() < full.abs() / 2.0, "{first:?}");
    let call = slot
        .restore(&SavedSlot {
            state: Some(level()),
            ..SavedSlot::default()
        })
        .expect("asked");
    slot.wait(call).expect("restored");
    go_on(&mut slot);
    plays_at(&mut processor, layout);

    let mut newer = slot.processor();
    let (_, first) = sound(&mut newer, layout);
    assert!(first[0].abs() > full.abs() / 2.0, "a dip: {first:?}");
    plays_at(&mut newer, layout);

    server.kill();
    let start = Instant::now();
    while !go_on(&mut slot)
        .iter()
        .any(|event| matches!(event, SlotEvent::Ended(_)))
    {
        assert!(start.elapsed() < LIMIT, "the end was not said");
    }
    assert!(newer.has_work(), "a fade is still to run");
    let (away, first) = sound(&mut newer, layout);
    assert_eq!(away, Some(Away::Empty));
    assert!(first[0].abs() > full.abs() / 2.0, "no fade out: {first:?}");
    let mut blocks = 0;
    while newer.has_work() {
        sound(&mut newer, layout);
        blocks += 1;
        assert!(blocks < 1000, "a fade that never ends");
    }
    assert_eq!(sound(&mut newer, layout).1[FRAMES - 1], 0.0);
}

/// A knob the app drives follows no reading, and a value turned just before a restore is not to
/// outlast it.
pub(crate) fn a_restore_goes_over_a_driven_knob_turned_before_it() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup, notifiers());
    install(&mut slot, in_server(&server, &files, Format::Clap));
    slot.set_driven(&[id(spec::id::GAIN)]);
    knob(&slot, spec::id::GAIN, 0.25);
    let call = slot.save();
    let saved = slot.wait(call).expect("saved");
    // Nothing takes this one before the restore does.
    knob(&slot, spec::id::GAIN, 0.75);
    let call = slot.restore(&saved).expect("asked");
    slot.wait(call).expect("restored");
    assert_eq!(knob_value(&slot, spec::id::GAIN), 0.25);
}

/// A knob turned before an install is still newer than the state saved before it, for the next
/// instance after that one.
pub(crate) fn a_knob_turned_before_an_install_outlasts_the_next_one() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let first = server();
    let mut original = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut original, in_server(&first, &files, Format::Clap));
    knob(&original, spec::id::GAIN, 0.25);
    let mut slot = PluginSlot::<Served>::from_saved(original.to_saved(), setup, notifiers());
    knob(&slot, spec::id::GAIN, 0.75);
    install(&mut slot, in_server(&first, &files, Format::Clap));
    first.kill();
    let start = Instant::now();
    while !go_on(&mut slot)
        .iter()
        .any(|event| matches!(event, SlotEvent::Ended(_)))
    {
        assert!(start.elapsed() < LIMIT, "the end was not said");
    }
    let second = server();
    install(&mut slot, in_server(&second, &files, Format::Clap));
    assert_eq!(knob_value(&slot, spec::id::GAIN), 0.75);
    assert_eq!(saved_value(&mut slot, spec::id::GAIN), 0.75);
}

pub(crate) fn the_crate_example_survives_a_crash() {
    let files = PluginFiles::new();
    let mut app = app::App::new(server_path(), source(&files, Format::Clap)).expect("starts");
    let mut newest = None;
    let mut to_audio = |processor| newest = Some(processor);
    to_audio(app.slot.processor());
    app.replace(source(&files, Format::Vst3)).expect("replaced");
    app.go_on(&mut to_audio).expect("goes on");
    // The new plugin's own ports.
    let layout = app.setup().layout.clone();
    let call = app
        .slot
        .restore(&SavedSlot {
            state: Some(level()),
            ..SavedSlot::default()
        })
        .expect("asked");
    app.slot.wait(call).expect("restored");
    knob(&app.slot, spec::id::GAIN, 0.25);
    // The state it gets after the crash is the last one saved.
    let call = app.slot.save();
    app.slot.wait(call).expect("saved");
    app.go_on(&mut to_audio).expect("goes on");
    let mut processor = app.slot.processor();

    let mut play = || {
        std::thread::scope(|scope| {
            let audio = scope.spawn(|| {
                output(&layout, |block, out| {
                    app::play(&mut processor, block, Instant::now() + LIMIT, out);
                })
            });
            audio.join().expect("a block")[FRAMES - 1]
        })
    };
    play();
    assert!(is_level(play(), 0.25));
    app.server.kill();
    let start = Instant::now();
    // The app's own loop: it hears of the end, starts a server and loads the plugin again.
    loop {
        app.go_on(&mut to_audio).expect("goes on");
        if is_level(play(), 0.25) && app.server.exit_status().is_none() {
            break;
        }
        assert!(start.elapsed() < LIMIT, "it does not play again");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(newest.is_some());
}

/// A new processor goes on where the old one was, as a graph that is built again does: the steady
/// tone has no dip. One that takes over after a gap fades in.
pub(crate) fn a_new_processor_goes_on_without_a_fade<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut old = levelled(&mut slot, &mut load);
    plays_at(&mut old, layout);
    let (_, steady) = sound(&mut old, layout);
    assert!(
        steady.iter().all(|&s| s == steady[0] && s != 0.0),
        "{steady:?}"
    );
    // The old graph's last block, then the new one's first, and one more of the old graph's: it
    // gets a gap, which is not what the place was last heard with.
    let mut new = slot.processor();
    assert_eq!(sound(&mut old, layout), (None, steady.clone()));
    assert_eq!(sound(&mut new, layout), (None, steady.clone()));
    assert_eq!(sound(&mut old, layout).0, Some(Away::Stale));
    assert_eq!(sound(&mut new, layout), (None, steady.clone()));
    // With no last block of the old one, the same.
    let mut newer = slot.processor();
    assert_eq!(sound(&mut newer, layout), (None, steady.clone()));

    // After a gap, the next processor begins from silence.
    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    assert_eq!(sound(&mut newer, layout).0, Some(Away::Empty));
    install(&mut slot, load());
    let mut after = slot.processor();
    let (away, first) = sound(&mut after, layout);
    assert_eq!(away, None);
    assert!(first[0].abs() < steady[0].abs() / 2.0, "{first:?}");
}

/// One block with what `push` gives it first.
fn block_with<P: Instance>(
    processor: &mut SlotProcessor<P, f32>,
    layout: &Layout,
    push: impl FnOnce(&mut SlotBlock<'_, P, f32>) + Send,
) -> Vec<f32> {
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let mut playing = processor.try_begin().expect("a plugin");
            push(&mut playing);
            run_block(playing, layout)
        });
        audio.join().expect("a block")
    })
}

/// `end_notes` releases what sounds, also a note an older processor started, and cuts nothing:
/// the release runs on, here in an instrument that reports no tail at all.
pub(crate) fn end_notes_releases_without_a_cut<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    install(&mut slot, load());
    let instrument = State::new(transcript::encode(&Saved {
        word: spec::script::NOTES | spec::script::RELEASE_TAIL,
        values: [0.5, 0.0, 0.0, 0.0, 0.0, 0.5],
        ..Saved::default()
    }));
    let call = slot
        .restore(&SavedSlot {
            state: Some(instrument),
            ..SavedSlot::default()
        })
        .expect("asked");
    slot.wait(call).expect("restored");
    go_on(&mut slot);
    // The tail is read as the plugin is activated.
    let call = slot.configure(setup.clone()).expect("asked");
    slot.wait(call).expect("configured");
    go_on(&mut slot);
    let mut old = slot.processor();
    block_with(&mut old, layout, |block| {
        block
            .push_event(Timed::new(
                Samples::ZERO,
                Event::NoteOn {
                    port: 0,
                    channel: 0,
                    key: NoteNumber::new(60).expect("a key"),
                    velocity: Velocity::new(1.0).expect("a velocity"),
                    id: None,
                },
            ))
            .expect("room for a note");
    });
    assert_eq!(plays_at(&mut old, layout), 60.0);

    let mut new = slot.processor();
    let released = block_with(&mut new, layout, |block| {
        assert_eq!(block.tail(), Tail::None);
        assert_eq!(block.max_block(), setup.max_block);
        block.end_notes();
    });
    assert!(released[0] > 59.0, "cut: {released:?}");
    assert!(
        released[FRAMES - 1] < released[0] && released[FRAMES - 1] > 0.0,
        "{released:?}"
    );
    for _ in 0..(spec::RELEASE_FRAMES as usize / FRAMES) {
        sound(&mut new, layout);
    }
    assert_eq!(plays_at(&mut new, layout), 0.0);
}

pub(crate) fn note(key: u8, is_on: bool) -> Timed<Event<'static>> {
    let (port, channel, id) = (0, 0, None);
    let key = NoteNumber::new(key).expect("a key");
    let velocity = Velocity::new(1.0).expect("a velocity");
    let event = if is_on {
        Event::NoteOn {
            port,
            channel,
            key,
            velocity,
            id,
        }
    } else {
        Event::NoteOff {
            port,
            channel,
            key,
            velocity,
            id,
        }
    };
    Timed::new(Samples::ZERO, event)
}

/// A block that takes no more events still takes a Note Off, so no note hangs.
pub(crate) fn a_full_block_has_room_for_a_note_off<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut small = setup.clone();
    small.capacity.events = NonZeroU32::new(4).expect("four");
    small.capacity.notes = NonZeroU32::new(8).expect("eight");
    install(&mut slot, load());
    let call = slot.configure(small).expect("asked");
    slot.wait(call).expect("configured");
    let instrument = State::new(transcript::encode(&Saved {
        word: spec::script::NOTES,
        values: [0.5, 0.0, 0.0, 0.0, 0.0, 0.5],
        ..Saved::default()
    }));
    let call = slot
        .restore(&SavedSlot {
            state: Some(instrument),
            ..SavedSlot::default()
        })
        .expect("asked");
    slot.wait(call).expect("restored");
    go_on(&mut slot);
    let mut processor = slot.processor();
    block_with(&mut processor, layout, |block| {
        block.push_event(note(60, true)).expect("room");
    });
    assert_eq!(plays_at(&mut processor, layout), 60.0);
    block_with(&mut processor, layout, |block| {
        for key in 40..44 {
            block.push_event(note(key, true)).expect("room");
        }
        assert!(block.push_event(note(44, true)).is_err(), "full");
        block.push_event(note(60, false)).expect("room for an off");
    });
    assert_eq!(plays_at(&mut processor, layout), 43.0);
    block_with(&mut processor, layout, |block| {
        for key in 40..44 {
            block.push_event(note(key, false)).expect("room");
        }
    });
    assert_eq!(plays_at(&mut processor, layout), 0.0);
}

/// One block, and its status.
fn status<P: Instance>(processor: &mut SlotProcessor<P, f32>, layout: &Layout) -> ProcessStatus {
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let playing = processor.try_begin().expect("a plugin");
            let mut status = None;
            output(layout, |block, out| {
                let played = playing.process_deadline(block, Instant::now() + LIMIT, out);
                status = Some(played.expect("a block"));
            });
            status.expect("a block ran")
        });
        audio.join().expect("a block")
    })
}

/// What a block says of its processor's limits, and what the slot says of the plugin it has.
pub(crate) fn a_block_says_what_drives_it_has_to_know<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    assert!(slot.accepts().is_none(), "nothing loaded yet");
    install(&mut slot, load());
    let accepts = slot.accepts().expect("a plugin");
    assert!(accepts.check_change(id(spec::id::GAIN)).is_ok());
    let knobs: Vec<_> = slot.params().params();
    let names: Vec<_> = knobs.iter().map(|knob| knob.name().to_owned()).collect();
    assert!(names.len() > 1, "{names:?}");
    for name in &names {
        let named = ParamId::new(name.parse().expect("an id"));
        assert!(slot.params().param(named).is_some(), "{name}");
        assert!(
            accepts.params.iter().any(|param| param.id == named),
            "{name}"
        );
    }

    let mut processor = slot.processor();
    block_with(&mut processor, layout, |block| {
        assert_eq!(block.max_block(), setup.max_block);
    });
    let mut larger = setup.clone();
    larger.max_block = MaxBlock::new(Samples::new(2 * FRAMES)).expect("a block");
    let call = slot.configure(larger.clone()).expect("asked");
    slot.wait(call).expect("configured");
    assert_eq!(slot.setup().max_block, larger.max_block);
    block_with(&mut processor, layout, |block| {
        assert_eq!(block.max_block(), larger.max_block);
    });
    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    assert!(slot.accepts().is_some(), "kept, as the activation is");
}

/// A block's status and `tail()` follow the tail the plugin reports: CLAP says its own status,
/// and for VST 3 the hosting says what is true by the tail.
pub(crate) fn the_status_of_a_block_follows_the_tail<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
    format: Format,
) {
    let layout = &setup.layout;
    install(&mut slot, load());
    let mut processor = slot.processor();
    let ending = match format {
        Format::Clap => ProcessStatus::Continue,
        _ => ProcessStatus::Tail,
    };
    assert_eq!(status(&mut processor, layout), ending);
    let finite = Tail::Finite(Samples::new(spec::DEFAULT_TAIL));
    block_with(&mut processor, layout, |block| {
        assert_eq!(block.tail(), finite);
    });
    let endless = State::new(transcript::encode(&Saved {
        word: spec::script::INFINITE_TAIL,
        values: [0.5, 0.0, 0.0, 0.0, 0.0, 0.5],
        ..Saved::default()
    }));
    let call = slot
        .restore(&SavedSlot {
            state: Some(endless),
            ..SavedSlot::default()
        })
        .expect("asked");
    slot.wait(call).expect("restored");
    go_on(&mut slot);
    let call = slot.configure(setup.clone()).expect("asked");
    slot.wait(call).expect("configured");
    go_on(&mut slot);
    assert_eq!(status(&mut processor, layout), ProcessStatus::Continue);
    block_with(&mut processor, layout, |block| {
        assert_eq!(block.tail(), Tail::Unbounded);
    });
}

/// A plugin that asks for a block, or says its tail changed, gives a resting slot work.
pub(crate) fn what_a_plugin_asks_for_is_work<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    install(&mut slot, load());
    let mut processor = slot.processor();
    for (trigger, what) in [
        (spec::trigger::PROCESS, Notice::ProcessRequested),
        (
            spec::trigger::TAIL,
            Notice::TailChanged(Tail::Finite(Samples::new(spec::DEFAULT_TAIL))),
        ),
    ] {
        for _ in 0..4 {
            sound(&mut processor, layout);
            go_on(&mut slot);
        }
        assert!(!processor.has_work(), "at rest before {what:?}");
        knob(&slot, SCRIPT, f64::from(trigger) / 255.0);
        sound(&mut processor, layout);
        assert!(!processor.has_work(), "not yet heard: {what:?}");
        let said = go_on(&mut slot);
        assert!(
            said.iter()
                .any(|event| matches!(event, SlotEvent::Notice(notice) if *notice == what)),
            "{what:?}: {said:?}"
        );
        assert!(processor.has_work(), "{what:?}");
    }
}

/// A block the plugin cannot play costs that block alone, and the knob it took goes with the next.
pub(crate) fn a_refused_block_is_followed_by_good_ones<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut processor = levelled(&mut slot, &mut load);
    plays_at(&mut processor, layout);
    knob(&slot, spec::id::GAIN, 0.25);
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let playing = processor.try_begin().expect("a plugin");
            output(layout, |mut block, out| {
                // The inputs of a good block, and no view for the plugin's outputs.
                block.audio_out = &mut [];
                let refused = playing.process_deadline(block, Instant::now() + LIMIT, out);
                assert_eq!(
                    refused.expect_err("no outputs").kind(),
                    ErrorKind::InvalidInput
                );
            });
        });
        audio.join().expect("a block");
    });
    let heard = plays_at(&mut processor, layout);
    assert!(is_level(heard, 0.25), "the plugin plays {heard} dB");
}

/// A knob that no block has played is in what `save` gives, and the next instance has it.
pub(crate) fn a_knob_no_block_has_played_is_saved<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    install(&mut slot, load());
    knob(&slot, spec::id::GAIN, 0.125);
    let call = slot.save();
    let saved = slot.wait(call).expect("saved");

    // The same in a slot that has nothing else of the first one.
    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    knob(&slot, spec::id::GAIN, 0.75);
    slot.restore_under_knobs(&SavedSlot::default())
        .expect("asked");
    let call = slot.restore(&saved).expect("asked");
    slot.wait(call).expect("restored");
    install(&mut slot, load());
    let mut processor = slot.processor();
    for _ in 0..4 {
        sound(&mut processor, &setup.layout);
    }
    go_on(&mut slot);
    let call = slot.save();
    let after = slot.wait(call).expect("saved");
    let state = after.state.expect("a state");
    let values = transcript::parse(&state.component)
        .expect("the plugin's state")
        .values;
    assert_eq!(values[0], 0.125);
}

/// A value saved as waiting for a parameter the plugin does not have does not fail the install.
pub(crate) fn a_waiting_value_of_no_parameter_does_not_fail_the_install<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let unknown = SavedSlot {
        state: Some(level()),
        params: vec![SavedParam {
            id: id(999),
            name: String::new(),
            value: n(0.5),
            is_newer: true,
        }],
        ..SavedSlot::default()
    };
    slot.restore_under_knobs(&unknown).expect("asked");
    install(&mut slot, load());
    let mut processor = slot.processor();
    sound(&mut processor, &setup.layout);
    assert!(!slot.is_empty());
}

/// A knob turned after the last save is what the next instance gets when the server ends.
pub(crate) fn a_knob_turned_after_a_save_reaches_the_next_instance(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let layout = &setup.layout;
    let first = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    let mut processor = levelled(&mut slot, &mut || in_server(&first, &files, format));
    plays_at(&mut processor, layout);
    let call = slot.save();
    slot.wait(call).expect("saved");
    knob(&slot, spec::id::GAIN, 0.125);
    first.kill();
    wait_for_the_end(&mut slot);
    let second = server();
    install(&mut slot, in_server(&second, &files, format));
    go_on(&mut slot);
    let heard = plays_at(&mut slot.processor(), layout);
    assert!(is_level(heard, 0.125), "{heard}");
}

fn wait_for_the_end(slot: &mut PluginSlot<Served>) {
    let start = Instant::now();
    while !std::iter::from_fn(|| slot.try_next_event())
        .any(|event| matches!(event, SlotEvent::Ended(_)))
    {
        assert!(start.elapsed() < LIMIT, "the end was not said");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A server that ends while a move or a restart runs leaves no call unanswered.
pub(crate) fn every_call_is_answered_when_the_server_ends(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    for round in 0..3 {
        let server = server();
        let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
        install(&mut slot, in_server(&server, &files, format));
        let mut processor = slot.processor();
        sound(&mut processor, &setup.layout);
        if round == 2 {
            knob(&slot, SCRIPT, f64::from(spec::trigger::RESTART) / 255.0);
            sound(&mut processor, &setup.layout);
        }
        // A save, then the move that the save has to come before.
        let save = slot.save();
        let mut larger = setup.clone();
        larger.max_block = MaxBlock::new(Samples::new(2 * FRAMES)).expect("a block");
        let configure = (round > 0).then(|| slot.configure(larger).expect("asked"));
        let restore = slot.restore(&SavedSlot {
            state: Some(level()),
            ..SavedSlot::default()
        });
        server.kill();
        // Each returns, with whatever it has to say.
        let _ = slot.wait(save);
        if let Some(configure) = configure {
            let _ = slot.wait(configure);
        }
        if let Ok(restore) = restore {
            let _ = slot.wait(restore);
        }
        wait_for_the_end(&mut slot);
        assert!(!slot.is_moving(), "round {round}");
    }
}

/// A server that does not run, as one a debugger holds, holds up no save, no knob and no drop of
/// the slot.
#[cfg(target_os = "linux")]
pub(crate) fn a_stopped_server_holds_nobody_up(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let held = HeldServer::new();
    let server = &held.server;
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(server, &files, format));
    let mut processor = slot.processor();
    sound(&mut processor, &setup.layout);

    held.stop();
    let start = Instant::now();
    let save = slot.save();
    knob(&slot, spec::id::GAIN, 0.25);
    let _ = slot.try_next_event();
    drop(save);
    drop(slot);
    let took = start.elapsed();
    held.go_on();
    assert!(took < Duration::from_secs(2), "{took:?}");
}

/// A slot whose events are not taken keeps one of each that says the same.
pub(crate) fn events_that_are_not_taken_are_merged<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    install(&mut slot, load());
    for round in 0..12 {
        let mut other = setup.clone();
        other.max_block = MaxBlock::new(Samples::new(FRAMES * (1 + round % 2))).expect("a block");
        let call = slot.configure(other).expect("asked");
        slot.wait(call).expect("configured");
    }
    let said: Vec<_> = std::iter::from_fn(|| slot.try_next_event()).collect();
    let count = |is: fn(&SlotEvent) -> bool| said.iter().filter(|event| is(event)).count();
    assert_eq!(
        count(|e| matches!(e, SlotEvent::Started { .. })),
        1,
        "{said:?}"
    );
    assert_eq!(count(|e| matches!(e, SlotEvent::ValuesRead)), 1, "{said:?}");
}

pub(crate) fn sustain(value: u8) -> Timed<Event<'static>> {
    Timed::new(
        Samples::ZERO,
        Event::Midi {
            port: 0,
            channel: 0,
            message: Message::ControlChange {
                controller: ControllerNumber::new(64).expect("the sustain pedal"),
                value: U7::new(value).expect("a data byte"),
            },
        },
    )
}

/// The control changes the CLAP test plugin was given: controller and value.
fn control_changes<P: Instance>(slot: &mut PluginSlot<P>) -> Vec<(u8, u8)> {
    let call = slot.save();
    let saved = slot.wait(call).expect("saved");
    let state = saved.state.expect("a state");
    let transcript = transcript::parse(&state.component).expect("the plugin's state");
    transcript
        .records
        .iter()
        .filter(|record| record.kind == Kind::Midi)
        .filter_map(|record| {
            let [_, status, number, value] = (record.value as u32).to_be_bytes();
            (status & 0xF0 == 0xB0).then_some((number, value))
        })
        .collect()
}

/// A loaded slot whose plugin writes the highest key that is down.
fn playing_notes<P: Instance>(
    slot: &mut PluginSlot<P>,
    load: &mut dyn FnMut() -> P,
    setup: &Setup,
) {
    install(slot, load());
    let instrument = State::new(transcript::encode(&Saved {
        word: spec::script::NOTES,
        values: [0.5, 0.0, 0.0, 0.0, 0.0, 0.5],
        ..Saved::default()
    }));
    let call = slot
        .restore(&SavedSlot {
            state: Some(instrument),
            ..SavedSlot::default()
        })
        .expect("asked");
    slot.wait(call).expect("restored");
    go_on(slot);
    let call = slot.configure(setup.clone()).expect("asked");
    slot.wait(call).expect("configured");
    go_on(slot);
}

/// What is pushed to a gap that is only for the moment goes with the next block.
pub(crate) fn events_of_a_busy_gap_reach_the_plugin<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut small = setup.clone();
    small.capacity.events = NonZeroU32::new(4).expect("four");
    small.capacity.notes = NonZeroU32::new(8).expect("eight");
    playing_notes(&mut slot, &mut load, &small);
    let mut old = slot.processor();
    let mut new = slot.processor();
    block_with(&mut old, layout, |block| {
        block.push_event(note(60, true)).expect("room");
        let _ = block.push_event(sustain(127));
    });
    assert_eq!(plays_at(&mut old, layout), 60.0);

    // The old processor has the plugin for a moment.
    let busy = |new: &mut SlotProcessor<P, f32>,
                old: &mut SlotProcessor<P, f32>,
                push: &(dyn Fn(&mut Gap<'_, f32>) + Sync)| {
        std::thread::scope(|scope| {
            let audio = scope.spawn(|| {
                let held = old.try_begin().expect("a plugin");
                let mut gap = new.try_begin().expect_err("the plugin is taken");
                assert_eq!(gap.away(), Away::Busy);
                push(&mut gap);
                drop(gap);
                drop(held);
            });
            audio.join().expect("a block");
        });
    };
    busy(&mut new, &mut old, &|gap| {
        let mut late = note(67, true);
        late.offset = Samples::new(FRAMES / 2);
        gap.push_event(note(60, false)).expect("room");
        gap.push_event(late).expect("room");
        gap.push_event(sustain(0)).expect("room");
    });
    assert!(new.has_work());
    let first = block_with(&mut new, layout, |_| {});
    // The block fades in after the gap, so its frames are looked at only for a sound at the
    // start, where a note at half the block would have none.
    assert!(first[1] > 0.0, "at the first frame: {first:?}");
    assert_eq!(plays_at(&mut new, layout), 67.0);
    block_with(&mut new, layout, |block| {
        block.push_event(note(67, false)).expect("room");
    });
    assert_eq!(plays_at(&mut new, layout), 0.0);

    // A gap takes as much as a block, and then still Note Offs.
    let mut newer = slot.processor();
    busy(&mut newer, &mut new, &|gap| {
        for key in 40..44 {
            gap.push_event(note(key, true)).expect("room");
        }
        let full = gap.push_event(note(44, true)).expect_err("full");
        assert_eq!(full.kind(), PushErrorKind::Full);
        gap.push_event(note(40, false)).expect("room for an off");
    });
    assert_eq!(plays_at(&mut newer, layout), 43.0);

    // What was kept for a plugin whose notes are over since is not given.
    let mut newest = slot.processor();
    busy(&mut newest, &mut newer, &|gap| {
        gap.push_event(note(72, true)).expect("room");
    });
    let call = slot.configure(setup.clone()).expect("asked");
    slot.wait(call).expect("configured");
    go_on(&mut slot);
    // The CLAP test plugin holds its own keys across this, so only the kept one is asked for.
    assert!(plays_at(&mut newest, layout) < 72.0);

    // Nor after another instance took the place. A restore does not end the notes, so what was
    // kept over one is still given.
    let mut holding = newest;
    for ending in ["replace", "restore"] {
        let mut next = slot.processor();
        busy(&mut next, &mut holding, &|gap| {
            gap.push_event(note(72, true)).expect("room");
        });
        let instrument = SavedSlot {
            state: Some(State::new(transcript::encode(&Saved {
                word: spec::script::NOTES,
                values: [0.5, 0.0, 0.0, 0.0, 0.0, 0.5],
                ..Saved::default()
            }))),
            ..SavedSlot::default()
        };
        if ending == "replace" {
            let call = slot.replace(load(), setup.clone()).expect("asked");
            slot.wait(call).expect("replaced");
            go_on(&mut slot);
        }
        let call = slot.restore(&instrument).expect("asked");
        slot.wait(call).expect("restored");
        go_on(&mut slot);
        let kept = if ending == "replace" { 0.0 } else { 72.0 };
        assert_eq!(plays_at(&mut next, layout), kept, "{ending}");
        // What was dropped, by this processor and those before it: one at the restart above.
        let dropped = 1 + u64::from(ending == "replace" || ending == "restore");
        assert_eq!(next.events_dropped(), Losses::refused(dropped), "{ending}");
        holding = next;
    }
    let mut newest = holding;

    // With no plugin there is nothing to keep it for.
    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    let mut gap = newest.try_begin().expect_err("no plugin");
    let refused = gap.push_event(note(60, true)).expect_err("no plugin");
    assert_eq!(refused.kind(), PushErrorKind::NoPlugin);
}

/// A pedal up pushed in a busy gap arrives. Only the CLAP test plugin records it.
pub(crate) fn a_pedal_up_of_a_busy_gap_arrives<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    install(&mut slot, load());
    let mut old = slot.processor();
    block_with(&mut old, layout, |block| {
        block.push_event(sustain(127)).expect("room");
    });
    let mut newer = slot.processor();
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let held = old.try_begin().expect("a plugin");
            let mut gap = newer.try_begin().expect_err("the plugin is taken");
            gap.push_event(sustain(0)).expect("room");
            drop(gap);
            drop(held);
        });
        audio.join().expect("a block");
    });
    sound(&mut newer, layout);
    assert_eq!(control_changes(&mut slot), [(64, 127), (64, 0)]);
}

/// A server that answers late does not lose the notes: a plugin that still owes an answer is not
/// reset, and what a refused block had goes with the next.
#[cfg(target_os = "linux")]
pub(crate) fn late_blocks_do_not_end_the_notes(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let layout = &setup.layout;
    let held = HeldServer::new();
    let server = &held.server;
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    playing_notes(&mut slot, &mut || in_server(server, &files, format), &setup);
    let mut processor = slot.processor();
    block_with(&mut processor, layout, |block| {
        block.push_event(note(60, true)).expect("room");
        block.push_event(note(64, true)).expect("room");
    });
    assert_eq!(plays_at(&mut processor, layout), 64.0);

    // A block of a server that does not run: its status, or why it has none.
    let late = |processor: &mut SlotProcessor<P0, f32>, event: Option<Timed<Event<'static>>>| {
        std::thread::scope(|scope| {
            let audio = scope.spawn(|| {
                let mut playing = processor.try_begin().expect("a plugin");
                if let Some(event) = event {
                    playing.push_event(event).expect("room");
                }
                let mut kind = None;
                output(layout, |block, out| {
                    let deadline = Instant::now() + Duration::from_millis(30);
                    let played = playing.process_deadline(block, deadline, out);
                    kind = played.err().map(|error| error.kind());
                });
                kind
            });
            audio.join().expect("a block")
        })
    };
    for (first, next, then) in [
        // Nothing pushed: both keys stay down.
        (None, [None, None, None], 64.0),
        // A Note Off in a block the slot could not send.
        (None, [Some(note(64, false)), None, None], 60.0),
        // A Note Off in the block that was late.
        (Some(note(60, false)), [None, None, None], 0.0),
    ] {
        let epoch = notes_epoch(&mut processor, layout);
        held.stop();
        assert_eq!(late(&mut processor, first), Some(ErrorKind::TimedOut));
        for event in next {
            assert_eq!(late(&mut processor, event), Some(ErrorKind::Busy));
        }
        held.go_on();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(plays_at(&mut processor, layout), then);
        assert_eq!(notes_epoch(&mut processor, layout), epoch);
        // All of it arrived, however often it was refused on the way.
        assert_eq!(lost_events(&mut processor, layout), Losses::ZERO);
    }

    // What a late block had was sent: it is not given again.
    held.stop();
    assert_eq!(
        late(&mut processor, Some(note(70, true))),
        Some(ErrorKind::TimedOut)
    );
    held.go_on();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(plays_at(&mut processor, layout), 70.0);
    let call = slot.save();
    let saved = slot.wait(call).expect("saved");
    let state = saved.state.expect("a state");
    let transcript = transcript::parse(&state.component).expect("the plugin's state");
    let given = transcript
        .records
        .iter()
        .filter(|record| record.kind == Kind::NoteOn && record.id & 0xFF == 70);
    assert_eq!(given.count(), 1);
}

#[cfg(target_os = "linux")]
type P0 = Served;

fn notes_epoch<P: Instance>(
    processor: &mut SlotProcessor<P, f32>,
    layout: &Layout,
) -> tutti_plugin_slot::Epoch {
    let mut epoch = None;
    block_with(processor, layout, |block| epoch = Some(block.notes_epoch()));
    epoch.expect("a block")
}

/// A server that can be stopped and let run again, as one a debugger holds. It is killed when
/// dropped.
#[cfg(target_os = "linux")]
pub(crate) struct HeldServer {
    pub(crate) server: Server,
    process: String,
    _directory: tempfile::TempDir,
}

#[cfg(target_os = "linux")]
impl HeldServer {
    pub(crate) fn new() -> HeldServer {
        // A name of its own, to find this server's process by.
        let directory = tempfile::tempdir().expect("a directory");
        let link = directory.path().join("held-server");
        std::os::unix::fs::symlink(server_path(), &link).expect("a link");
        let server = Server::spawn(link.clone(), Timeouts::new().with_spawn(LIMIT))
            .wait()
            .expect("the server starts");
        let process = std::fs::read_dir("/proc")
            .expect("the processes")
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .find(|process| {
                std::fs::read(format!("/proc/{process}/cmdline"))
                    .is_ok_and(|line| line.starts_with(link.as_os_str().as_encoded_bytes()))
            })
            .expect("the server's process");
        HeldServer {
            server,
            process,
            _directory: directory,
        }
    }

    fn signal(&self, name: &str) {
        let sent = std::process::Command::new("kill")
            .args([name, &self.process])
            .status();
        assert!(sent.expect("kill runs").success());
    }

    /// Stops the server, and returns once the system says that every thread of it is stopped: `kill`
    /// returns before they are.
    pub(crate) fn stop(&self) {
        self.signal("-STOP");
        let deadline = Instant::now() + LIMIT;
        while !self.is_stopped() {
            assert!(Instant::now() < deadline, "the server does not stop");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn is_stopped(&self) -> bool {
        std::fs::read_dir(format!("/proc/{}/task", self.process))
            .expect("the server's threads")
            .all(|thread| {
                let stat = thread.expect("a thread").path().join("stat");
                // One that has ended since it was listed runs no more.
                let Ok(stat) = std::fs::read_to_string(stat) else {
                    return true;
                };
                // The state follows the name, which is in parentheses and may have any byte in it.
                let (_, after) = stat.rsplit_once(')').expect("a thread's state");
                after.trim_start().starts_with('T')
            })
    }

    pub(crate) fn go_on(&self) {
        self.signal("-CONT");
    }
}

#[cfg(target_os = "linux")]
impl Drop for HeldServer {
    fn drop(&mut self) {
        self.server.kill();
    }
}

/// A caller whose blocks never fit fills the room of one block and no more.
pub(crate) fn blocks_that_never_fit_end_at_full<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let mut small = setup.clone();
    small.capacity.events = NonZeroU32::new(4).expect("four");
    playing_notes(&mut slot, &mut load, &small);
    let mut processor = slot.processor();
    let mut taken = Vec::new();
    for key in 40..60 {
        std::thread::scope(|scope| {
            let audio = scope.spawn(|| {
                let mut playing = processor.try_begin().expect("a plugin");
                match playing.push_event(note(key, true)) {
                    Ok(()) => taken.push(key),
                    Err(full) => assert_eq!(full.kind(), PushErrorKind::Full),
                }
                output(layout, |mut block, out| {
                    // No view for the plugin's outputs.
                    block.audio_out = &mut [];
                    let refused = playing.process_deadline(block, Instant::now() + LIMIT, out);
                    assert_eq!(
                        refused.expect_err("no outputs").kind(),
                        ErrorKind::InvalidInput
                    );
                });
            });
            audio.join().expect("a block");
        });
    }
    assert_eq!(taken, [40, 41, 42, 43]);
    // The sixteen that found no room, and none of those that were kept.
    assert_eq!(lost_events(&mut processor, layout), Losses::refused(16));
    assert_eq!(plays_at(&mut processor, layout), 43.0);
}

/// `end_notes` leaves the instrument at rest: pedals that are down are lifted, once. Only the CLAP
/// test plugin records it.
pub(crate) fn end_notes_lifts_the_pedals<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    install(&mut slot, load());
    let mut processor = slot.processor();
    block_with(&mut processor, layout, |block| {
        block.push_event(sustain(127)).expect("room");
    });
    block_with(&mut processor, layout, |block| block.end_notes());
    sound(&mut processor, layout);
    block_with(&mut processor, layout, |block| block.end_notes());
    sound(&mut processor, layout);
    assert_eq!(control_changes(&mut slot), [(64, 127), (64, 0)]);
}

/// Events of one frame reach the plugin as they were pushed, in a gap or in a block.
pub(crate) fn one_frame_goes_as_pushed<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    playing_notes(&mut slot, &mut load, setup);
    let mut processor = slot.processor();
    let mut newer = slot.processor();
    // Struck, released and struck again, all while the plugin is busy.
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let held = processor.try_begin().expect("a plugin");
            let mut gap = newer.try_begin().expect_err("the plugin is taken");
            for on in [true, false, true] {
                gap.push_event(note(40, on)).expect("room");
            }
            drop(gap);
            drop(held);
        });
        audio.join().expect("a block");
    });
    assert_eq!(plays_at(&mut newer, layout), 40.0);
    // `end_notes` is before all that the block pushes.
    block_with(&mut newer, layout, |block| {
        block.end_notes();
        block.push_event(note(40, false)).expect("room");
        block.push_event(note(40, true)).expect("room");
    });
    assert_eq!(plays_at(&mut newer, layout), 40.0);
}

/// A block that fails after its deadline ends the notes as one that fails in time does.
#[cfg(target_os = "linux")]
pub(crate) fn a_late_block_that_fails_resets(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let layout = &setup.layout;
    let held = HeldServer::new();
    let server = &held.server;
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    playing_notes(&mut slot, &mut || in_server(server, &files, format), &setup);
    let mut processor = slot.processor();
    block_with(&mut processor, layout, |block| {
        block.push_event(note(60, true)).expect("room");
    });
    assert_eq!(plays_at(&mut processor, layout), 60.0);
    let epoch = notes_epoch(&mut processor, layout);
    let script = |slot: &mut PluginSlot<Served>, word| {
        let state = State::new(transcript::encode(&Saved {
            word,
            values: [0.5, 0.0, 0.0, 0.0, 0.0, 0.5],
            ..Saved::default()
        }));
        let saved = SavedSlot {
            state: Some(state),
            ..SavedSlot::default()
        };
        let call = slot.restore(&saved).expect("asked");
        slot.wait(call).expect("restored");
    };
    script(
        &mut slot,
        spec::script::NOTES | spec::script::REFUSE_PROCESS,
    );
    held.stop();
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let playing = processor.try_begin().expect("a plugin");
            output(layout, |block, out| {
                let deadline = Instant::now() + Duration::from_millis(30);
                let late = playing.process_deadline(block, deadline, out);
                assert_eq!(late.expect_err("stopped").kind(), ErrorKind::TimedOut);
            });
        });
        audio.join().expect("a block");
    });
    held.go_on();
    std::thread::sleep(Duration::from_millis(200));
    script(&mut slot, spec::script::NOTES);
    assert_ne!(notes_epoch(&mut processor, layout), epoch);
    assert_eq!(plays_at(&mut processor, layout), 0.0);
}

fn lost_events<P: Instance>(processor: &mut SlotProcessor<P, f32>, layout: &Layout) -> Losses {
    let mut lost = None;
    block_with(processor, layout, |block| {
        lost = Some(block.counts().input_events_lost);
    });
    lost.expect("a block")
}

/// A late failure that arrives when a block has begun waits for the next one: the plugin is not
/// reset in the middle of it, nor twice.
#[cfg(target_os = "linux")]
pub(crate) fn a_late_failure_is_read_as_a_block_begins(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let layout = &setup.layout;
    let held = HeldServer::new();
    let server = &held.server;
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    playing_notes(&mut slot, &mut || in_server(server, &files, format), &setup);
    let mut processor = slot.processor();
    sound(&mut processor, layout);
    held.stop();
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let mut kinds = [None; 2];
            for (turn, kind) in kinds.iter_mut().enumerate() {
                let playing = processor.try_begin().expect("a plugin");
                if turn == 1 {
                    // The answer arrives while this block is the caller's.
                    held.go_on();
                    std::thread::sleep(Duration::from_millis(200));
                }
                output(layout, |block, out| {
                    let deadline = Instant::now() + Duration::from_millis(30);
                    let played = playing.process_deadline(block, deadline, out);
                    *kind = played.err().map(|error| error.kind());
                });
            }
            assert_eq!(kinds, [Some(ErrorKind::TimedOut), Some(ErrorKind::Busy)]);
        });
        audio.join().expect("two blocks");
    });
}

/// A block of `processor` that does not fit the plugin, so that what is pushed to it is kept.
fn kept_by<P: Instance>(
    processor: &mut SlotProcessor<P, f32>,
    layout: &Layout,
    event: Timed<Event<'static>>,
) {
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let mut playing = processor.try_begin().expect("a plugin");
            playing.push_event(event).expect("room");
            output(layout, |mut block, out| {
                block.audio_out = &mut [];
                let refused = playing.process_deadline(block, Instant::now() + LIMIT, out);
                assert!(refused.is_err(), "no outputs");
            });
        });
        audio.join().expect("a block");
    });
}

/// What a processor keeps and never gives, as another plays the plugin first, is counted, and the
/// plugin comes to rest: a Note Off among it would otherwise leave its note sounding.
pub(crate) fn events_left_by_a_processor_end_the_notes<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    playing_notes(&mut slot, &mut load, setup);
    let mut counted = 0;
    // How the events came to be kept, and what becomes of the processor that has them.
    for (from, then) in [
        ("a block", "alive"),
        ("a gap", "alive"),
        ("a block", "dropped"),
        ("a gap", "dropped on another thread"),
    ] {
        let case = format!("{from}, {then}");
        let mut old = slot.processor();
        block_with(&mut old, layout, |block| {
            block.push_event(note(60, true)).expect("room");
        });
        assert_eq!(plays_at(&mut old, layout), 60.0, "{case}");
        let epoch = notes_epoch(&mut old, layout);
        if from == "a block" {
            kept_by(&mut old, layout, note(60, false));
        } else {
            // A newer one keeps them while `old` has the plugin for a moment.
            let mut newer = slot.processor();
            std::thread::scope(|scope| {
                let audio = scope.spawn(|| {
                    let held = old.try_begin().expect("a plugin");
                    let mut gap = newer.try_begin().expect_err("the plugin is taken");
                    gap.push_event(note(60, false)).expect("room");
                    drop(gap);
                    drop(held);
                });
                audio.join().expect("a block");
            });
            old = newer;
        }
        let mut next = slot.processor();
        let mut old = Some(old);
        match then {
            "dropped" => drop(old.take()),
            "dropped on another thread" => {
                let gone = old.take();
                std::thread::scope(|scope| {
                    scope.spawn(|| drop(gone)).join().expect("dropped");
                });
            }
            _ => {}
        }
        counted += 1;
        assert_eq!(plays_at(&mut next, layout), 0.0, "{case}");
        assert_eq!(next.events_dropped(), Losses::refused(counted), "{case}");
        assert_eq!(slot.events_dropped(), Losses::refused(counted), "{case}");
        let after = notes_epoch(&mut next, layout);
        assert_ne!(after, epoch, "{case}");
        // Once: the plugin is at rest and stays as it is played.
        block_with(&mut next, layout, |block| {
            block.push_event(note(62, true)).expect("room");
        });
        assert_eq!(plays_at(&mut next, layout), 62.0, "{case}");
        assert_eq!(notes_epoch(&mut next, layout), after, "{case}");
        // One that plays again later has nothing left to give.
        drop(next);
        if let Some(mut old) = old {
            assert_eq!(plays_at(&mut old, layout), 62.0, "{case}");
            assert_eq!(old.events_dropped(), Losses::refused(counted), "{case}");
            block_with(&mut old, layout, |block| {
                block.push_event(note(62, false)).expect("room");
            });
            assert_eq!(plays_at(&mut old, layout), 0.0, "{case}");
        } else {
            let mut last = slot.processor();
            block_with(&mut last, layout, |block| {
                block.push_event(note(62, false)).expect("room");
            });
            assert_eq!(plays_at(&mut last, layout), 0.0, "{case}");
        }
    }

    // Kept over a restart, which ends the notes itself: counted, and no second ending.
    let mut old = slot.processor();
    sound(&mut old, layout);
    kept_by(&mut old, layout, note(64, true));
    let call = slot.configure(setup.clone()).expect("asked");
    slot.wait(call).expect("configured");
    go_on(&mut slot);
    let mut next = slot.processor();
    sound(&mut next, layout);
    assert_eq!(next.events_dropped(), Losses::refused(counted + 1));
}

/// A pedal that was kept down or up is lifted with the rest. Only the CLAP test plugin records
/// it.
pub(crate) fn events_left_by_a_processor_lift_the_pedals<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    install(&mut slot, load());
    let mut old = slot.processor();
    block_with(&mut old, layout, |block| {
        block.push_event(sustain(127)).expect("room");
    });
    kept_by(&mut old, layout, sustain(0));
    let mut next = slot.processor();
    sound(&mut next, layout);
    assert_eq!(control_changes(&mut slot), [(64, 127), (64, 0)]);
    assert_eq!(next.events_dropped(), Losses::refused(1));
}

/// What a processor that takes over pushes into its first gap comes after the plugin is put at
/// rest, and the notes epoch has moved by then: whoever keeps a record of notes reads it there,
/// forgets what came before, and keeps what it pushes.
pub(crate) fn a_gap_sees_the_notes_end_before_it_takes_a_note<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    playing_notes(&mut slot, &mut load, setup);
    // Three processors, each newer than the one before: the first has the plugin while the
    // others find it taken.
    let mut holder = slot.processor();
    let mut old = slot.processor();
    let mut next = slot.processor();
    block_with(&mut holder, layout, |block| {
        block.push_event(note(60, true)).expect("room");
    });
    assert_eq!(plays_at(&mut holder, layout), 60.0);
    let before = notes_epoch(&mut holder, layout);
    let mut seen = Vec::new();
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let held = holder.try_begin().expect("a plugin");
            // The Note Off is kept, and the processor that has it never plays.
            let mut gap = old.try_begin().expect_err("the plugin is taken");
            seen.push(gap.notes_epoch());
            gap.push_event(note(60, false)).expect("room");
            drop(gap);
            let mut gap = next.try_begin().expect_err("the plugin is taken");
            assert_eq!(gap.away(), Away::Busy);
            seen.push(gap.notes_epoch());
            gap.push_event(note(62, true)).expect("room");
            drop(gap);
            let gap = next.try_begin().expect_err("the plugin is taken");
            seen.push(gap.notes_epoch());
            drop(gap);
            drop(held);
        });
        audio.join().expect("a block");
    });
    // It differs at the new one's first gap, and once.
    assert_eq!(seen[0], before);
    assert_ne!(seen[1], before);
    assert_eq!(seen[2], seen[1]);
    assert_eq!(plays_at(&mut next, layout), 62.0);
    assert_eq!(notes_epoch(&mut next, layout), seen[1]);
    assert_eq!(next.events_dropped(), Losses::refused(1));
    // 60 is not under it.
    block_with(&mut next, layout, |block| {
        block.push_event(note(62, false)).expect("room");
    });
    assert_eq!(plays_at(&mut next, layout), 0.0);
}

/// A gap of before the notes last ended pushes late, after a newer processor kept a Note Off:
/// what is then left is still known to be for a note that sounds.
pub(crate) fn a_late_gap_does_not_hide_that_notes_sound<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    playing_notes(&mut slot, &mut load, setup);
    let mut holder = slot.processor();
    let mut early = slot.processor();
    let (is_waiting, waits) = mpsc::channel();
    let (go, goes) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let held = holder.try_begin().expect("a plugin");
            let mut gap = early.try_begin().expect_err("the plugin is taken");
            drop(held);
            is_waiting.send(()).expect("the test");
            // The notes end, and another processor plays, while the gap is still held.
            goes.recv().expect("the test");
            gap.push_event(note(70, true)).expect("room");
        });
        waits.recv().expect("the gap");
        let call = slot.configure(setup.clone()).expect("asked");
        slot.wait(call).expect("configured");
        go_on(&mut slot);
        let mut playing = slot.processor();
        block_with(&mut playing, layout, |block| {
            block.push_event(note(60, true)).expect("room");
        });
        assert_eq!(plays_at(&mut playing, layout), 60.0);
        kept_by(&mut playing, layout, note(60, false));
        go.send(()).expect("the gap");
    });
    let mut next = slot.processor();
    assert_eq!(plays_at(&mut next, layout), 0.0);
}

/// A plugin may keep its voices and its pedals over being activated again, as a CLAP plugin does,
/// and the notes are said to be over there: it is brought to rest.
pub(crate) fn a_plugin_activated_again_is_at_rest<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    playing_notes(&mut slot, &mut load, setup);
    let mut processor = slot.processor();
    block_with(&mut processor, layout, |block| {
        block.push_event(note(60, true)).expect("room");
        block.push_event(sustain(127)).expect("room");
    });
    assert_eq!(plays_at(&mut processor, layout), 60.0);
    let before = notes_epoch(&mut processor, layout);

    // What it was restored to, then the same instance activated again.
    let call = slot.save();
    let saved = slot.wait(call).expect("saved");
    let call = slot.restore(&saved).expect("asked");
    slot.wait(call).expect("restored");
    let mut smaller = setup.clone();
    smaller.max_block = MaxBlock::new(Samples::new(2 * FRAMES)).expect("a block");
    let call = slot.configure(smaller).expect("asked");
    slot.wait(call).expect("configured");
    go_on(&mut slot);

    let mut processor = slot.processor();
    assert_eq!(plays_at(&mut processor, layout), 0.0);
    assert_ne!(notes_epoch(&mut processor, layout), before);
}

/// As [`a_plugin_activated_again_is_at_rest`], for a pedal: the new activation knows of none, and
/// the slot lifts what was put down.
pub(crate) fn a_plugin_activated_again_has_its_pedals_up<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    install(&mut slot, load());
    let mut processor = slot.processor();
    block_with(&mut processor, layout, |block| {
        block.push_event(sustain(127)).expect("room");
    });
    let mut smaller = setup.clone();
    smaller.max_block = MaxBlock::new(Samples::new(2 * FRAMES)).expect("a block");
    let call = slot.configure(smaller).expect("asked");
    slot.wait(call).expect("configured");
    go_on(&mut slot);
    let mut processor = slot.processor();
    sound(&mut processor, layout);
    assert_eq!(control_changes(&mut slot), [(64, 127), (64, 0)]);
}

/// A pedal put down after the activation, in a gap, stays down: only what was down before is
/// lifted, and that before anything kept, also over a block that is dropped.
pub(crate) fn a_pedal_pushed_after_the_activation_stays_down<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    install(&mut slot, load());
    let mut processor = slot.processor();
    block_with(&mut processor, layout, |block| {
        block.push_event(sustain(127)).expect("room");
    });
    let mut smaller = setup.clone();
    smaller.max_block = MaxBlock::new(Samples::new(2 * FRAMES)).expect("a block");
    let call = slot.configure(smaller).expect("asked");
    slot.wait(call).expect("configured");
    go_on(&mut slot);
    let mut holder = slot.processor();
    let mut next = slot.processor();
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            // A block that is given to no plugin, and a gap of the next processor meanwhile.
            let held = holder.try_begin().expect("a plugin");
            let mut gap = next.try_begin().expect_err("the plugin is taken");
            gap.push_event(sustain(127)).expect("room");
            drop(gap);
            drop(held);
            // And one of its own that is dropped.
            drop(next.try_begin().expect("a plugin"));
        });
        audio.join().expect("a block");
    });
    sound(&mut next, layout);
    assert_eq!(control_changes(&mut slot), [(64, 127), (64, 0), (64, 127)]);
}

/// A pedal let up in a block the plugin never gets is still down there, and is lifted when the
/// plugin is activated again.
pub(crate) fn a_pedal_up_that_never_arrived_is_not_believed<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    install(&mut slot, load());
    for is_refused in [false, true] {
        let mut processor = slot.processor();
        block_with(&mut processor, layout, |block| {
            block.push_event(sustain(127)).expect("room");
        });
        std::thread::scope(|scope| {
            let audio = scope.spawn(|| {
                let mut playing = processor.try_begin().expect("a plugin");
                playing.push_event(sustain(0)).expect("room");
                if is_refused {
                    output(layout, |mut block, out| {
                        // No view for the plugin's outputs.
                        block.audio_out = &mut [];
                        let refused = playing.process_deadline(block, Instant::now() + LIMIT, out);
                        assert_eq!(
                            refused.expect_err("no outputs").kind(),
                            ErrorKind::InvalidInput
                        );
                    });
                }
            });
            audio.join().expect("a block");
        });
        let mut smaller = setup.clone();
        let frames = if is_refused { 3 } else { 2 } * FRAMES;
        smaller.max_block = MaxBlock::new(Samples::new(frames)).expect("a block");
        let call = slot.configure(smaller).expect("asked");
        slot.wait(call).expect("configured");
        go_on(&mut slot);
        let mut processor = slot.processor();
        sound(&mut processor, layout);
        let heard = control_changes(&mut slot);
        assert_eq!(heard.last(), Some(&(64, 0)), "{is_refused}: {heard:?}");
    }
}

/// A processor's first block on a slot with no plugin, and its first on one that got a plugin,
/// allocate and free nothing: this thread's first of the slot's locks is no exception.
pub(crate) fn a_first_block_allocates_nothing<P: Instance>(
    mut slot: PluginSlot<P>,
    mut load: impl FnMut() -> P,
    _: &Setup,
) {
    let mut processor = slot.processor();
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let mut audio = vec![0.0_f32; 2 * FRAMES];
            let output = PlanesMut::new(&mut audio, tutti_buffers::ChannelCount::STEREO)
                .expect("two channels");
            let mut outputs = [output];
            assert_no_alloc::assert_no_alloc(|| {
                let gap = processor.try_begin().expect_err("no plugin");
                gap.fill(&mut outputs);
            });
        });
        audio.join().expect("a block");
    });
    install(&mut slot, load());
    let mut processor = slot.processor();
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            assert_no_alloc::assert_no_alloc(|| {
                drop(processor.try_begin().expect("a plugin"));
            });
        });
        audio.join().expect("a block");
    });
}
