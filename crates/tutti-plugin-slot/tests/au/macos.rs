//! Apple's delay, low-pass filter and matrix reverb in a slot.
//!
//! What is looked at is what a knob of the slot reads, what the unit itself says of the parameter,
//! and what the slot told. A failure prints all three, and what was done before it.

use std::fmt::Write as _;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use libtest_mimic::Trial;
use tutti_buffers::{ChannelCount, MaxBlock, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_plugin_db::PluginId;
use tutti_plugin_host::{MainThreadMarker, Plugin};
use tutti_plugin_slot::{PluginSlot, SlotBlock, SlotProcessor};
use tutti_plugin_types::{
    Capacity, Host, Layout, Output, ParamChange, ParamId, ParamRange, PresetLocation, Process,
    Setup,
};
use tutti_rt_notify::Notifiers;
use tutti_units::{Normalized, SampleRate, Samples};

const DELAY: &str = "au:aufx/dely/appl";
const LOW_PASS: &str = "au:aufx/lpas/appl";
const REVERB: &str = "au:aufx/mrev/appl";
const FRAMES: usize = 256;
const LIMIT: Duration = Duration::from_secs(20);

pub(crate) fn trials() -> Vec<Trial> {
    macro_rules! trials {
        ($($name:ident),* $(,)?) => {
            vec![$(Trial::test(stringify!($name), || {
                $name();
                Ok(())
            })),*]
        };
    }
    trials![
        an_installed_unit_plays_silence,
        a_knob_turned_between_and_during_blocks_reaches_the_unit,
        what_was_saved_comes_back_with_and_without_a_plugin,
        a_preset_turns_the_knobs,
        another_instance_keeps_the_knobs_and_another_plugin_has_its_own,
        a_configure_keeps_the_knobs,
        a_dropped_block_loses_no_value,
        a_removed_unit_leaves_the_knobs,
        a_value_written_after_a_rate_change_is_in_the_range_the_unit_says_then,
        random_lives,
    ]
}

fn host() -> Host {
    Host::new("tutti-plugin-slot tests", "1.0")
}

fn notifiers() -> &'static Notifiers {
    static NOTIFIERS: LazyLock<Notifiers> = LazyLock::new(|| {
        let (notifiers, tick) = Notifiers::new();
        std::thread::spawn(move || tick.expect("a tick").run());
        notifiers
    });
    &NOTIFIERS
}

fn load(unit: &str) -> Plugin {
    let main = MainThreadMarker::new().expect("a trial runs on the main thread");
    let id: PluginId = unit.parse().expect("an id");
    Plugin::load(id, &host(), main)
        .wait()
        .unwrap_or_else(|error| panic!("{unit} does not load: {error:?}"))
}

fn setup(unit: &str) -> Setup {
    let mut plugin = load(unit);
    let layout = Layout::default_for(&plugin.ports().expect("ports"));
    let block = MaxBlock::new(Samples::new(FRAMES)).expect("a block");
    Setup::new(SampleRate::HZ_48000, block, layout)
}

fn value(value: f64) -> Normalized {
    Normalized::new(value).expect("a value")
}

/// A slot with a unit in it, its processor, and what happened to it.
struct Rig {
    slot: PluginSlot<Plugin>,
    processor: SlotProcessor<Plugin>,
    setup: Setup,
    /// The delay's wet mix, in percent, 50 at first.
    mix: ParamId,
    log: String,
}

impl Rig {
    fn new() -> Rig {
        let setup = setup(DELAY);
        let mut plugin = load(DELAY);
        let mix = plugin
            .params()
            .expect("parameters")
            .into_iter()
            .flatten()
            .find(|p| (p.range().start(), p.range().end()) == (0.0, 100.0))
            .expect("the wet mix")
            .id();
        let mut slot = PluginSlot::in_process(setup.clone(), notifiers(), host()).0;
        let call = slot.install(load(DELAY)).expect("free");
        slot.wait(call).expect("installed");
        let processor = slot.processor();
        let mut rig = Rig {
            slot,
            processor,
            setup,
            mix,
            log: String::from("install the delay\n"),
        };
        rig.settle();
        rig
    }

    fn did(&mut self, what: impl std::fmt::Display) {
        writeln!(self.log, "{what}").expect("a string");
    }

    /// Takes what the slot tells, into the log.
    fn go_on(&mut self) {
        while let Some(event) = self.slot.try_next_event() {
            writeln!(self.log, "  told {event:?}").expect("a string");
        }
    }

    /// One block of silence on an audio thread, `during` it if it has the plugin. Returns the
    /// loudest sample, or nothing for a gap.
    fn block_with(
        &mut self,
        is_played: bool,
        during: impl FnOnce(&mut SlotBlock<'_, Plugin>) + Send,
    ) -> Option<f32> {
        let layout = self.setup.layout.clone();
        let processor = &mut self.processor;
        std::thread::scope(|scope| {
            let audio = scope.spawn(move || {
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
                let channels = ChannelCount::STEREO;
                let mut audio = vec![1.0_f32; FRAMES * channels.count()];
                let mut outputs = [PlanesMut::new(&mut audio, channels).expect("planes")];
                let mut out = Output::new(&Capacity::default());
                match processor.try_begin() {
                    Ok(mut playing) => {
                        during(&mut playing);
                        if is_played {
                            let block = Process::new(Samples::new(FRAMES))
                                .audio_in(&inputs)
                                .audio_out(&mut outputs);
                            playing
                                .process_deadline(block, Instant::now() + LIMIT, &mut out)
                                .expect("a block");
                        }
                    }
                    Err(gap) => {
                        gap.fill(&mut outputs);
                        return None;
                    }
                }
                is_played.then(|| audio.iter().fold(0.0_f32, |most, s| most.max(s.abs())))
            });
            audio.join().expect("a block")
        })
    }

    fn block(&mut self) -> Option<f32> {
        self.block_with(true, |_| {})
    }

    /// Lets both sides do all they have to do.
    fn settle(&mut self) {
        for _ in 0..4 {
            self.go_on();
            self.block();
        }
        self.go_on();
    }

    fn turn(&mut self, to: f64) {
        self.did(format!("turn the mix to {to}"));
        let knob = self.slot.params().param(self.mix).expect("the mix's knob");
        knob.store(value(to));
    }

    fn knob(&self, id: ParamId) -> f64 {
        let knob = self.slot.params().param(id).expect("a knob");
        knob.load().get()
    }

    fn in_the_unit(&mut self, id: ParamId) -> Option<f64> {
        let controller = self.slot.instance_mut()?;
        Some(controller.value(id).expect("a value").get())
    }

    /// The range the unit says now.
    fn range(&mut self, id: ParamId) -> ParamRange {
        let controller = self.slot.instance_mut().expect("a unit");
        controller
            .params()
            .into_iter()
            .flatten()
            .flatten()
            .find(|p| p.id() == id)
            .expect("the parameter")
            .range()
    }

    /// The unit's value, in its own units.
    fn plain(&mut self, id: ParamId) -> f64 {
        let controller = self.slot.instance_mut().expect("a unit");
        let value = controller.value(id).expect("a value");
        controller.to_plain(id, value).expect("a plain value")
    }

    /// The range and the flags the unit has now, and what the knob and the unit are in it.
    fn described(&mut self, id: ParamId) -> String {
        let knob = self.slot.params().param(id).expect("a knob").load();
        let Some(controller) = self.slot.instance_mut() else {
            return "no unit".to_owned();
        };
        let info = controller
            .params()
            .into_iter()
            .flatten()
            .flatten()
            .find(|p| p.id() == id);
        let unit = controller
            .value(id)
            .and_then(|value| controller.to_plain(id, value));
        format!(
            "range and flags: {:?}; plain: the knob {:?}, the unit {unit:?}",
            info.map(|info| (info.range(), info.flags())),
            controller.to_plain(id, knob),
        )
    }

    /// The knob, and the unit if one is there, read `expected`.
    #[track_caller]
    fn assert_mix(&mut self, expected: f64) {
        let knob = self.knob(self.mix);
        let unit = self.in_the_unit(self.mix);
        let near = |found: f64| (found - expected).abs() < 1e-3;
        assert!(
            near(knob) && unit.is_none_or(near),
            "expected {expected}: the knob reads {knob}, the unit says {unit:?}\n{}",
            self.log
        );
    }

    fn save(&mut self) -> tutti_plugin_slot::SavedSlot {
        let call = self.slot.save().expect("asked");
        let saved = self.slot.wait(call).expect("saved");
        self.did(format!("saved {:?}", saved.params));
        saved
    }

    fn restore(&mut self, saved: &tutti_plugin_slot::SavedSlot) {
        self.did("restore");
        let call = self.slot.restore(saved).expect("asked");
        let refused = self.slot.wait(call).expect("restored");
        assert!(refused.is_empty(), "{refused:?}\n{}", self.log);
    }

    fn configure(&mut self) {
        self.did("configure");
        let call = self.slot.configure(self.setup.clone()).expect("free");
        self.slot.wait(call).expect("configured");
    }

    /// Another instance of the delay, which takes over the last one's.
    fn install(&mut self) {
        self.did("install another delay");
        let call = self.slot.install(load(DELAY)).expect("free");
        self.slot.wait(call).expect("installed");
    }

    /// Another plugin in the slot's place, which has its own values.
    fn replace(&mut self, unit: &str) {
        self.did(format!("replace by {unit}"));
        self.setup = setup(unit);
        let call = self
            .slot
            .replace(load(unit), self.setup.clone())
            .expect("free");
        self.slot.wait(call).expect("replaced");
        self.processor = self.slot.processor();
    }

    fn remove(&mut self) {
        self.did("remove");
        let call = self.slot.remove().expect("free");
        self.slot.wait(call).expect("removed");
    }
}

fn an_installed_unit_plays_silence() {
    let mut rig = Rig::new();
    assert!(rig.slot.accepts().is_some());
    assert_eq!(rig.block(), Some(0.0), "{}", rig.log);
    rig.assert_mix(0.5);
}

fn a_knob_turned_between_and_during_blocks_reaches_the_unit() {
    let mut rig = Rig::new();
    rig.turn(0.25);
    rig.settle();
    rig.assert_mix(0.25);
    let knob = rig.slot.params().param(rig.mix).expect("the mix's knob");
    rig.did("turn the mix to 0.75 during a block");
    rig.block_with(true, |_| knob.store(value(0.75)));
    rig.settle();
    rig.assert_mix(0.75);
    // With no block at all, the control side gives it.
    rig.turn(0.1);
    for _ in 0..4 {
        rig.go_on();
    }
    rig.settle();
    rig.assert_mix(0.1);
}

fn what_was_saved_comes_back_with_and_without_a_plugin() {
    let mut rig = Rig::new();
    rig.turn(0.2);
    rig.settle();
    let saved = rig.save();
    assert!(saved.state.is_some(), "a unit has a state\n{}", rig.log);
    rig.turn(0.9);
    rig.settle();
    rig.restore(&saved);
    rig.settle();
    rig.assert_mix(0.2);

    rig.remove();
    rig.turn(0.9);
    rig.restore(&saved);
    rig.assert_mix(0.2);
    let without = rig.save();
    assert_eq!(without.params, saved.params, "{}", rig.log);
    rig.install();
    rig.settle();
    rig.assert_mix(0.2);
}

fn a_preset_turns_the_knobs() {
    let mut rig = Rig::new();
    rig.replace(REVERB);
    rig.settle();
    let ids: Vec<ParamId> = rig.save().params.iter().map(|p| p.id).collect();
    let read = |rig: &mut Rig| -> Vec<(ParamId, f64, Option<f64>)> {
        ids.iter()
            .map(|&id| (id, rig.knob(id), rig.in_the_unit(id)))
            .collect()
    };
    let mut seen = Vec::new();
    // Apple numbers the factory presets of its reverb from 0.
    for key in ["0", "3"] {
        rig.did(format!("load the preset {key}"));
        let call = rig
            .slot
            .load_preset(PresetLocation::Plugin, Some(key))
            .expect("asked");
        let loaded = rig.slot.wait(call);
        loaded.unwrap_or_else(|error| panic!("preset {key}: {error:?}\n{}", rig.log));
        rig.settle();
        let values = read(&mut rig);
        rig.did(format!("knobs and unit {values:?}"));
        for &(id, knob, unit) in &values {
            assert!(
                unit.is_some_and(|unit| (unit - knob).abs() < 1e-3),
                "preset {key}: the knob of {id:?} reads {knob}, the unit says {unit:?}\n{}",
                rig.log
            );
        }
        seen.push(values);
    }
    assert_ne!(seen[0], seen[1], "the presets differ\n{}", rig.log);
}

fn another_instance_keeps_the_knobs_and_another_plugin_has_its_own() {
    let mut rig = Rig::new();
    rig.turn(0.3);
    rig.settle();
    rig.install();
    rig.settle();
    rig.assert_mix(0.3);
    assert_eq!(rig.block(), Some(0.0), "{}", rig.log);

    // The same unit as another plugin: it starts as it is.
    rig.replace(DELAY);
    rig.settle();
    rig.assert_mix(0.5);

    rig.turn(0.8);
    rig.settle();
    rig.replace(LOW_PASS);
    rig.settle();
    assert_eq!(rig.block(), Some(0.0), "{}", rig.log);
    let params = rig.save().params;
    assert!(!params.is_empty(), "the filter has knobs\n{}", rig.log);
    for param in params {
        let knob = rig.knob(param.id);
        let unit = rig.in_the_unit(param.id);
        let is_near = unit.is_some_and(|unit| (unit - knob).abs() < 1e-3);
        assert!(
            is_near,
            "the knob of {:?} reads {knob}, the unit says {unit:?}\n{}\n{}",
            param.id,
            rig.described(param.id),
            rig.log
        );
    }
}

fn a_configure_keeps_the_knobs() {
    let mut rig = Rig::new();
    rig.turn(0.35);
    // Before any block has had it.
    rig.configure();
    rig.settle();
    rig.assert_mix(0.35);
    rig.setup.max_block = MaxBlock::new(Samples::new(FRAMES * 2)).expect("a block");
    rig.configure();
    rig.settle();
    rig.assert_mix(0.35);
    assert_eq!(rig.block(), Some(0.0), "{}", rig.log);
}

fn a_dropped_block_loses_no_value() {
    let mut rig = Rig::new();
    rig.turn(0.65);
    rig.did("a block is begun and dropped");
    rig.block_with(false, |_| {});
    rig.settle();
    rig.assert_mix(0.65);
}

fn a_removed_unit_leaves_the_knobs() {
    let mut rig = Rig::new();
    rig.turn(0.15);
    rig.settle();
    rig.remove();
    rig.settle();
    assert!(rig.slot.is_empty(), "{}", rig.log);
    rig.assert_mix(0.15);
    assert_eq!(rig.block(), None, "a gap\n{}", rig.log);
    rig.install();
    rig.settle();
    rig.assert_mix(0.15);
}

/// Numbers that are the same on every run.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

/// Short runs of what an app does, in any order. The knob and the unit are looked at after each
/// settling.
fn random_lives() {
    for seed in 1..=8_u64 {
        let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut rig = Rig::new();
        rig.did(format!("seed {seed}"));
        let mut expected = 0.5;
        let mut saved = (rig.save(), expected);
        for _ in 0..30 {
            match random.below(10) {
                0 => {
                    expected = (random.below(100) as f64) / 100.0;
                    rig.turn(expected);
                }
                1 => {
                    expected = (random.below(100) as f64) / 100.0;
                    rig.did(format!("turn the mix to {expected} during a block"));
                    let knob = rig.slot.params().param(rig.mix).expect("the mix's knob");
                    let mut is_turned = false;
                    rig.block_with(true, |_| {
                        knob.store(value(expected));
                        is_turned = true;
                    });
                    // With no plugin there is a gap and no block, and it is turned in that.
                    if !is_turned {
                        knob.store(value(expected));
                    }
                }
                2 => {
                    rig.did("a block");
                    rig.block();
                }
                3 => {
                    rig.did("a block is begun and dropped");
                    rig.block_with(false, |_| {});
                }
                4 => rig.configure(),
                5 => {
                    rig.settle();
                    saved = (rig.save(), expected);
                }
                6 => {
                    rig.restore(&saved.0);
                    expected = saved.1;
                }
                7 => rig.install(),
                8 => {
                    rig.settle();
                    rig.remove();
                }
                _ => {
                    rig.settle();
                    rig.assert_mix(expected);
                }
            }
            if rig.slot.is_empty() && random.below(2) == 0 {
                rig.install();
            }
        }
        rig.settle();
        rig.assert_mix(expected);
    }
}

/// The highest cutoff of the low-pass is a part of the sample rate, so it moves with it. A value
/// written after that, in each of the three ways there are, is one of the range the unit says then.
fn a_value_written_after_a_rate_change_is_in_the_range_the_unit_says_then() {
    let cutoff = load(LOW_PASS)
        .params()
        .expect("parameters")
        .into_iter()
        .flatten()
        .find(|p| p.range().end() > 1000.0)
        .expect("the cutoff")
        .id();
    let mut rig = Rig::new();
    rig.replace(LOW_PASS);
    rig.settle();
    let at_48k = rig.range(cutoff);
    rig.setup.sample_rate = SampleRate::HZ_96000;
    rig.configure();
    rig.settle();
    let at_96k = rig.range(cutoff);
    assert!(
        at_96k.end() > at_48k.end(),
        "the range moves: {at_48k:?}, then {at_96k:?}\n{}",
        rig.log
    );

    // Each stays under the old maximum, so that a host that has the old range still reads what
    // the unit has.
    let mut found = Vec::new();

    rig.did("turn the slot's knob");
    let knob = rig.slot.params().param(cutoff).expect("a knob");
    knob.store(value(0.3));
    rig.settle();
    found.push(("the knob", 0.3, rig.plain(cutoff)));

    rig.did("push a change in a block");
    rig.block_with(true, |block| {
        let change = ParamChange {
            id: cutoff,
            value: value(0.4),
        };
        block
            .push_param(Timed::new(Samples::ZERO, change))
            .expect("room");
    });
    rig.settle();
    found.push(("a pushed change", 0.4, rig.plain(cutoff)));

    rig.did("set at the controller");
    let controller = rig.slot.instance_mut().expect("a unit");
    controller.set(cutoff, value(0.2)).expect("set");
    rig.settle();
    found.push(("set", 0.2, rig.plain(cutoff)));

    let range = rig.range(cutoff);
    let wrong: Vec<_> = found
        .iter()
        .map(|&(way, to, plain)| (way, to, plain, range.unnormalize(value(to))))
        .filter(|&(_, _, plain, wanted)| (plain - wanted).abs() > 1.0)
        .collect();
    assert!(
        wrong.is_empty(),
        "(way, written, the unit's plain value, wanted): {wrong:?}\nthe range now {range:?}, \
         at 48 kHz {at_48k:?}\n{}",
        rig.log
    );
}
