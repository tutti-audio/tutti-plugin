//! Lives of a slot: what an app does to it and to its processor, in any order, each from a seed.
//!
//! Lives differ in the plugin they start with: some have a parameter for the bypass, and some can
//! be restored to another latency.
//!
//! The app's model is small. Its knobs, bypass and track name are what it last set or restored.
//! The notes and the pedal it has down are what a push took.
//!
//! At every save the slot says what the model does of the knobs, the bypass and the track name. At
//! every settling so does the plugin, in its state: Gain, Tone, the bypass where a knob is it, and
//! the track name. A knob's value that the save says is still to be given may be missing from that
//! state, and is played until it is there. Where the plugin has no bypass, it is only asked that
//! the slot tells it, which it refuses. At latency zero the highest key down is the one that
//! sounds, and CLAP's plugin has the pedal.
//!
//! What the model does not know by itself: which of the pushes are taken (only that most are, of
//! those to a plugin), and when the notes' epoch moves (only that it does not, from a settling to
//! the next step that may end notes).
//!
//! `SLOT_LIVES` sets how many lives each hosting has, and `SLOT_SEED` runs the steps of one of
//! them. It does not repeat the timing between a server and its client, so a failure that hangs on
//! that may not come back.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use tutti_plugin_slot::{Call, Epoch, InstallError, SaveError, Setting, SlotEvent};
use tutti_plugin_types::{Activation, Error, TrackInfo};
use tutti_shared_plugin::transcript::Kind;
use tutti_units::Latency;

use super::*;
use crate::turns::{note, output, sustain};

/// Enough for seconds of a run.
const LIVES: u64 = 60;
const STEPS: u32 = 30;
/// One life in so many waits out the spacing between restarts, and the others start a kept one.
const PATIENT: u64 = 16;
/// The parameters the app turns, and where a state of the test plugin has each.
const KNOBS: [(u32, usize); 2] = [(spec::id::GAIN, 0), (spec::id::TONE, 5)];
/// The test plugin's knob for its bypass, where it has one: off and on are its ends.
const BYPASS_KNOB: (u32, usize) = (spec::id::MODE, 1);

/// What the plugin's state holds for the knob of `param` at `knob`. CLAP's knob is linear in the
/// range the plugin declares, 20 to 20000 for Tone, whose own map, which the state has, is not.
fn held(format: Format, param: u32, knob: f64) -> f64 {
    if format == Format::Clap && param == spec::id::TONE {
        let plain = 20.0 + knob * (20_000.0 - 20.0);
        -(plain / 20_000.0).ln() / 1000_f64.ln()
    } else {
        knob
    }
}

/// Which plugin a life starts with.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Start {
    Plain,
    /// With a parameter for its bypass.
    BypassKnob,
    /// Two of the saves are of two latencies. With the longer one it plays no notes.
    Latency,
}

impl Start {
    fn of(seed: u64) -> Start {
        match seed % 3 {
            0 => Start::Plain,
            1 => Start::BypassKnob,
            _ => Start::Latency,
        }
    }

    fn knobs(self) -> Vec<(u32, usize)> {
        let bypass = (self == Start::BypassKnob).then_some(BYPASS_KNOB);
        KNOBS.into_iter().chain(bypass).collect()
    }

    /// The state that makes the test plugin an instrument of `word`.
    fn state(self, word: u32) -> State {
        let trigger = match self {
            Start::Plain => 0,
            Start::BypassKnob => spec::trigger::EXTRA_FLAGS,
            Start::Latency => spec::trigger::LATENCY,
        };
        State::new(transcript::encode(&Saved {
            word,
            values: [0.5, 0.0, 0.0, 0.0, f64::from(trigger) / 255.0, 0.5],
            ..Saved::default()
        }))
    }
}
const NAMES: [&str; 3] = ["Lead", "Bass", "Pad"];

/// Numbers that are the same on every run.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }

    fn chance(&mut self, in_a_hundred: u64) -> bool {
        self.below(100) < in_a_hundred
    }
}

/// What the app knows.
#[derive(Clone)]
struct Model {
    /// In the order of [`Start::knobs`].
    knobs: Vec<f64>,
    latency: Latency,
    bypass: Option<bool>,
    track: Option<&'static str>,
    keys: BTreeSet<u8>,
    is_pedal_down: bool,
    /// The notes' epoch as the last block or gap had it.
    notes: Option<Epoch>,
}

#[derive(Clone, Copy, Debug)]
enum Push {
    Note(u8, bool),
    Pedal(bool),
}

/// What becomes of a block that has the plugin.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Played,
    Dropped,
    /// It has no view for the outputs.
    Refused,
    /// Its deadline is over as it starts, which only a server minds.
    Late,
}

/// One block, or the gap in its place.
struct Report {
    away: Option<Away>,
    notes: Epoch,
    /// Which of the pushes were taken.
    taken: Vec<bool>,
    /// What a block that was played sounds like, at its end.
    heard: Option<f32>,
}

fn event(push: Push) -> Timed<tutti_plugin_types::Event<'static>> {
    match push {
        Push::Note(key, is_on) => note(key, is_on),
        Push::Pedal(is_down) => sustain(if is_down { 127 } else { 0 }),
    }
}

fn report<P: Instance>(
    processor: &mut SlotProcessor<P, f32>,
    layout: &Layout,
    end: End,
    pushes: &[Push],
    turn: impl FnOnce() + Send,
) -> Report {
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| match processor.try_begin() {
            Ok(mut playing) => {
                let notes = playing.notes_epoch();
                let taken = pushes
                    .iter()
                    .map(|&push| playing.push_event(event(push)).is_ok())
                    .collect();
                turn();
                let mut is_played = false;
                let mut heard = None;
                if end != End::Dropped {
                    let last = output(layout, |mut block, out| {
                        let deadline = match end {
                            End::Late => Instant::now(),
                            _ => Instant::now() + LIMIT,
                        };
                        if end == End::Refused {
                            block.audio_out = &mut [];
                        }
                        match playing.process_deadline(block, deadline, out) {
                            Ok(_) => is_played = true,
                            Err(error) => assert!(
                                matches!(
                                    error.kind(),
                                    ErrorKind::TimedOut | ErrorKind::Busy | ErrorKind::InvalidInput
                                ),
                                "{error}"
                            ),
                        }
                    });
                    heard = is_played.then(|| last[FRAMES - 1]);
                }
                Report {
                    away: None,
                    notes,
                    taken,
                    heard,
                }
            }
            Err(mut gap) => {
                let away = Some(gap.away());
                let notes = gap.notes_epoch();
                let taken = pushes
                    .iter()
                    .map(|&push| gap.push_event(event(push)).is_ok())
                    .collect();
                turn();
                output(layout, |block, _| {
                    gap.fill(block.audio_out);
                });
                Report {
                    away,
                    notes,
                    taken,
                    heard: None,
                }
            }
        });
        audio.join().expect("a block")
    })
}

/// A plugin that holds a value in its own units gives it back a rounding off.
fn is_near(found: f64, wanted: f64) -> bool {
    (found - wanted).abs() < 1e-9
}

struct Life<'a, P: Instance> {
    slot: PluginSlot<P>,
    processor: SlotProcessor<P, f32>,
    load: &'a mut dyn FnMut() -> P,
    setup: Setup,
    /// A CLAP plugin records the pedal, and a server can be late.
    format: Format,
    is_in_a_server: bool,
    random: Random,
    model: Model,
    saves: Vec<SavedSlot>,
    node: Epoch,
    /// The latency `node` was made for.
    latency: Latency,
    start: Start,
    knobs: Vec<(u32, usize)>,
    log: String,
    /// A step since the last settling may end the notes.
    may_end_notes: bool,
    /// How often the plugin has said it has no bypass.
    bypass_refusals: u32,
    pushes: Pushes,
    /// This life waits out the spacing between restarts.
    is_patient: bool,
}

/// The pushes to a plugin, and how many of them were taken.
#[derive(Default)]
struct Pushes {
    made: usize,
    taken: usize,
}

/// A life that fails says its seed and its steps, whatever panicked.
impl<P: Instance> Drop for Life<'_, P> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{}", self.log);
        }
    }
}

impl<P: Instance> Life<'_, P> {
    fn did(&mut self, what: impl std::fmt::Display) {
        writeln!(self.log, "{what}").expect("a string");
    }

    fn go_on(&mut self) {
        while let Some(event) = self.slot.try_next_event() {
            if matches!(event, SlotEvent::Refused(Setting::Bypass, _)) {
                self.bypass_refusals += 1;
            }
            writeln!(self.log, "  told {event:?}").expect("a string");
        }
    }

    /// Takes a block's word for the notes, then what it took.
    fn heed(&mut self, report: &Report, pushes: &[Push]) {
        assert_ne!(
            report.away,
            Some(Away::Stale),
            "the newest processor is stale\n{}",
            self.log
        );
        let before = self.model.notes.replace(report.notes);
        if before != Some(report.notes) {
            assert!(
                before.is_none() || self.may_end_notes,
                "the notes ended with nothing to end them\n{}",
                self.log
            );
            self.model.keys.clear();
            self.model.is_pedal_down = false;
        }
        for (&push, _) in pushes
            .iter()
            .zip(&report.taken)
            .filter(|(_, taken)| **taken)
        {
            match push {
                Push::Note(key, true) => {
                    self.model.keys.insert(key);
                }
                Push::Note(key, false) => {
                    self.model.keys.remove(&key);
                }
                Push::Pedal(is_down) => self.model.is_pedal_down = is_down,
            }
        }
    }

    fn block(&mut self, end: End, pushes: &[Push]) -> Report {
        // A server that is late with a block has the plugin reset.
        self.may_end_notes |= end == End::Late;
        let found = report(&mut self.processor, &self.setup.layout, end, pushes, || {});
        self.did(format!(
            "  {end:?} {pushes:?}: away {:?}, taken {:?}, {:?}",
            found.away, found.taken, found.notes
        ));
        if found.away.is_none() {
            self.pushes.made += pushes.len();
            self.pushes.taken += found.taken.iter().filter(|&&taken| taken).count();
        }
        // What is pushed to a block that is dropped is forgotten with it.
        let is_forgotten = end == End::Dropped && found.away.is_none();
        self.heed(&found, if is_forgotten { &[] } else { pushes });
        found
    }

    fn pushes(&mut self) -> Vec<Push> {
        let mut keys = self.model.keys.clone();
        (0..self.random.below(3))
            .map(|_| {
                if self.format == Format::Clap && self.random.chance(30) {
                    return Push::Pedal(self.random.chance(50));
                }
                let key = 60 + u8::try_from(self.random.below(4)).expect("a small number");
                let is_on = !keys.remove(&key);
                if is_on {
                    keys.insert(key);
                }
                Push::Note(key, is_on)
            })
            .collect()
    }

    /// Both sides do all they have to do. Gives what the last block sounds like, with a plugin.
    fn settle(&mut self) -> Option<f32> {
        let start = Instant::now();
        let mut played = 0;
        let mut last = None;
        while played < 4 {
            assert!(start.elapsed() < LIMIT, "it does not settle\n{}", self.log);
            self.go_on();
            let found = self.block(End::Played, &[]);
            if self.slot.is_moving() || (found.away.is_none() && found.heard.is_none()) {
                played = 0;
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            if found.away == Some(Away::Empty) {
                last = None;
            } else if found.heard.is_some() {
                last = found.heard;
            }
            played += 1;
        }
        self.go_on();
        last
    }

    fn saved(&mut self, call: Call<SavedSlot, SaveError>) -> SavedSlot {
        let saved = self
            .slot
            .wait(call)
            .unwrap_or_else(|error| panic!("{error}\n{}", self.log));
        self.is_saved_as_modelled(&saved);
        saved
    }

    fn is_saved_as_modelled(&mut self, saved: &SavedSlot) {
        for (&knob, &(param, _)) in self.model.knobs.iter().zip(&self.knobs) {
            let found = saved.params.iter().find(|p| p.id == id(param));
            let found = found.expect("a knob").value.get();
            assert!(
                is_near(found, knob),
                "parameter {param} in a save: {found}, not {knob}\n{}",
                self.log
            );
        }
        assert_eq!(saved.bypass, self.model.bypass, "bypass\n{}", self.log);
        assert_eq!(
            saved.bypass_param,
            (self.start == Start::BypassKnob).then(|| id(BYPASS_KNOB.0)),
            "the parameter of the bypass\n{}",
            self.log
        );
        assert_eq!(
            saved.track_name.as_deref(),
            self.model.track,
            "track\n{}",
            self.log
        );
    }

    /// The knobs, what is saved, and what the plugin has and sounds are the model's.
    fn check(&mut self) {
        self.did("settle");
        let mut heard = self.settle();
        for (&knob, &(param, _)) in self.model.knobs.iter().zip(&self.knobs) {
            let found = self.slot.params().param(id(param)).expect("a knob");
            let found = found.load().get();
            assert!(
                is_near(found, knob),
                "knob {param}: {found}, not {knob}\n{}",
                self.log
            );
        }
        let start = Instant::now();
        // A value can be on its way still: a server asked for it may not have given it to the
        // plugin's processor by the blocks that have been played.
        let (saved, plugin) = loop {
            let call = self.slot.save();
            let saved = self.saved(call);
            if self.slot.is_empty() {
                self.may_end_notes = false;
                return;
            }
            let state = saved.state.as_ref().expect("a state");
            let plugin = transcript::parse(&state.component).expect("the plugin's state");
            let mut is_pending = false;
            for (&knob, &(param, at)) in self.model.knobs.iter().zip(&self.knobs) {
                let (found, wanted) = (plugin.values[at], held(self.format, param, knob));
                if is_near(found, wanted) {
                    continue;
                }
                let kept = saved.params.iter().find(|p| p.id == id(param));
                assert!(
                    kept.expect("a knob").is_newer,
                    "the plugin's parameter {param}: {found}, not {wanted}\n{}",
                    self.log
                );
                is_pending = true;
            }
            if !is_pending {
                break (saved, plugin);
            }
            assert!(
                start.elapsed() < LIMIT,
                "a value stays on its way\n{}",
                self.log
            );
            std::thread::sleep(Duration::from_millis(1));
            heard = self.settle();
        };
        if let Some(name) = self.model.track {
            let mut head = [0; 4];
            let len = name.len().min(4);
            head[..len].copy_from_slice(&name.as_bytes()[..len]);
            // A record that did not fit may be a newer one.
            if plugin.dropped == 0 {
                assert_eq!(
                    crate::session::told_track(&saved),
                    Some((u32::from_le_bytes(head), name.len() as f64)),
                    "the track the plugin has\n{}",
                    self.log
                );
            }
        }
        let highest = self.model.keys.last().map_or(0.0, |&key| f32::from(key));
        if self.model.latency == Latency::ZERO {
            assert_eq!(heard, Some(highest), "the notes that sound\n{}", self.log);
        }
        if self.format == Format::Clap && plugin.dropped == 0 {
            let is_down = plugin.records.iter().fold(false, |is_down, record| {
                let [_, status, number, value] = (record.value as u32).to_be_bytes();
                match record.kind {
                    Kind::Reset => false,
                    Kind::Midi if status & 0xF0 == 0xB0 && number == 64 => value > 0,
                    _ => is_down,
                }
            });
            assert_eq!(is_down, self.model.is_pedal_down, "the pedal\n{}", self.log);
        }
        self.may_end_notes = false;
    }

    /// A knob is turned between blocks, or on the audio thread within one or within a gap.
    fn turn(&mut self) {
        let at = self.random.below(self.knobs.len() as u64) as usize;
        let param = self.knobs[at].0;
        // Steps that a state of the plugin holds exactly.
        let mut to = f64::from(u32::try_from(self.random.below(17)).expect("small")) / 16.0;
        if param == BYPASS_KNOB.0 {
            to = to.round();
        }
        self.model.knobs[at] = to;
        let knob = self.slot.params().param(id(param)).expect("a knob");
        match self.random.below(3) {
            0 => {
                self.did(format!("turn {param} to {to}"));
                knob.store(n(to));
            }
            how => {
                let end = if how == 1 { End::Played } else { End::Dropped };
                self.did(format!("turn {param} to {to} in a {end:?} block"));
                let found = report(&mut self.processor, &self.setup.layout, end, &[], || {
                    knob.store(n(to))
                });
                self.heed(&found, &[]);
            }
        }
    }

    fn another_block(&mut self) {
        let pushes = self.pushes();
        let end = match self.random.below(8) {
            0 => End::Dropped,
            1 => End::Refused,
            2 if self.is_in_a_server => End::Late,
            _ => End::Played,
        };
        self.block(end, &pushes);
    }

    /// The plugin is another processor's, which takes a newer one's gap.
    fn busy_gap(&mut self) {
        let pushes = self.pushes();
        let mut next = self.slot.processor();
        let (processor, layout) = (&mut self.processor, &self.setup.layout);
        let found = std::thread::scope(|scope| {
            let audio = scope.spawn(|| {
                let held = processor.try_begin();
                let found = report(&mut next, layout, End::Played, &pushes, || {});
                drop(held);
                found
            });
            audio.join().expect("a block")
        });
        self.processor = next;
        self.did(format!(
            "a newer processor, the old one with a block {pushes:?}: away {:?}, taken {:?}, {:?}",
            found.away, found.taken, found.notes
        ));
        self.heed(&found, &pushes);
    }

    fn install(&mut self) {
        self.did("install another instance");
        let mut plugin = (self.load)();
        let start = Instant::now();
        // As [`when_free`], with the instance given back.
        let call = loop {
            match self.slot.install(plugin) {
                Ok(call) => break call,
                Err(InstallError::Busy(back)) => plugin = back,
                Err(error) => panic!("{error}\n{}", self.log),
            }
            assert!(start.elapsed() < LIMIT, "it stays busy\n{}", self.log);
            self.go_on();
            std::thread::sleep(Duration::from_millis(1));
        };
        self.slot.wait(call).expect("installed");
    }

    fn remove(&mut self) {
        self.did("remove");
        let call = when_free(&mut self.slot, PluginSlot::remove);
        self.slot.wait(call).expect("removed");
    }

    fn configure(&mut self) {
        let frames = FRAMES << self.random.below(3);
        self.did(format!("configure for {frames}"));
        self.setup.max_block = MaxBlock::new(Samples::new(frames)).expect("a block");
        let setup = self.setup.clone();
        let call = when_free(&mut self.slot, |slot| slot.configure(setup.clone()));
        self.slot.wait(call).expect("configured");
    }

    /// A save asked while a move runs has what the slot has after it.
    fn save_in_a_move(&mut self) {
        let frames = FRAMES << self.random.below(3);
        self.did(format!("configure for {frames} and save at once"));
        self.setup.max_block = MaxBlock::new(Samples::new(frames)).expect("a block");
        let setup = self.setup.clone();
        let moved = when_free(&mut self.slot, |slot| slot.configure(setup.clone()));
        let save = self.slot.save();
        self.slot.wait(moved).expect("configured");
        let saved = self.saved(save);
        self.saves.push(saved);
    }

    /// Puts every knob in the middle, and the bypass off, and saves that.
    fn first_save(&mut self) {
        self.model.knobs = self
            .knobs
            .iter()
            .map(|&(param, _)| if param == BYPASS_KNOB.0 { 0.0 } else { 0.5 })
            .collect();
        for (&(param, _), &value) in self.knobs.iter().zip(&self.model.knobs) {
            knob(&self.slot, param, value);
        }
        self.settle();
        let call = self.slot.save();
        let saved = self.saved(call);
        self.saves.push(saved);
        self.may_end_notes = false;
    }

    fn restore(&mut self) {
        let at = self.random.below(self.saves.len() as u64) as usize;
        self.restore_at(at);
    }

    fn restore_at(&mut self, at: usize) {
        self.did(format!("restore save {at}"));
        self.may_end_notes = true;
        let saved = self.saves[at].clone();
        let call = when_free(&mut self.slot, |slot| slot.restore(&saved));
        let refused = self.slot.wait(call).expect("restored");
        assert!(refused.is_empty(), "{refused:?}\n{}", self.log);
        for (knob, &(param, _)) in self.model.knobs.iter_mut().zip(&self.knobs) {
            let found = saved.params.iter().find(|p| p.id == id(param));
            *knob = found.expect("a knob").value.get();
        }
        self.model.bypass = saved.bypass.or(self.model.bypass);
        let named = NAMES
            .into_iter()
            .find(|&n| Some(n) == saved.track_name.as_deref());
        self.model.track = named.or(self.model.track);
        if let Some(activation) = &saved.activation {
            self.model.latency = activation.latency();
            self.wait_for_latency();
        }
    }

    /// A restored state can have the plugin ask for a restart, which takes a moment, or, soon
    /// after another, up to a second: most lives start it then, as an app does before an export.
    fn wait_for_latency(&mut self) {
        let start = Instant::now();
        let wanted = Some(self.model.latency);
        let mut is_started = self.is_patient;
        while self.slot.is_moving() || self.slot.activation().map(Activation::latency) != wanted {
            assert!(
                start.elapsed() < LIMIT,
                "the latency is not {wanted:?}\n{}",
                self.log
            );
            self.go_on();
            self.block(End::Played, &[]);
            if !is_started {
                is_started = self.slot.start_kept_restart();
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn bypass(&mut self, is_bypassed: bool) {
        self.did(format!("bypass {is_bypassed}"));
        self.slot.set_bypass(is_bypassed);
        if let Some(at) = self.knobs.iter().position(|&(id, _)| id == BYPASS_KNOB.0) {
            self.model.knobs[at] = f64::from(u8::from(is_bypassed));
            return;
        }
        self.model.bypass = Some(is_bypassed);
        // The plugin has no bypass, and says so each time it is told.
        let before = self.bypass_refusals;
        let start = Instant::now();
        while !self.slot.is_empty() && self.bypass_refusals == before {
            assert!(
                start.elapsed() < LIMIT,
                "the plugin is not told the bypass\n{}",
                self.log
            );
            self.go_on();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn step(&mut self) {
        let step = self.random.below(20);
        // A newer processor, a move, a restore: each may end the notes, also a while later.
        self.may_end_notes |= matches!(step, 9..=13 | 15 | 16);
        match step {
            0..=3 => self.turn(),
            4..=8 => self.another_block(),
            9 => self.busy_gap(),
            10 => {
                self.did("a newer processor");
                self.processor = self.slot.processor();
            }
            11 => self.configure(),
            12 => self.install(),
            13 => self.remove(),
            14 => {
                self.did("save");
                let call = self.slot.save();
                let saved = self.saved(call);
                self.saves.push(saved);
            }
            15 => self.save_in_a_move(),
            16 => self.restore(),
            17 => {
                let is_bypassed = self.random.chance(50);
                self.bypass(is_bypassed);
            }
            18 => {
                let name = NAMES[self.random.below(NAMES.len() as u64) as usize];
                self.did(format!("track {name}"));
                self.slot.set_track(&TrackInfo {
                    name: Some(name.to_owned()),
                    ..TrackInfo::default()
                });
                self.model.track = Some(name);
            }
            _ => self.check(),
        }
        if self.slot.is_empty() && self.random.chance(40) {
            self.may_end_notes = true;
            self.install();
        }
        // A node fits the same plugin as before for as long as the latency is the same.
        let latency = self.slot.activation().map(Activation::latency);
        let latency = latency.expect("it was activated");
        let node = self.slot.node_epoch();
        assert_eq!(
            node == self.node,
            latency == self.latency,
            "the node epoch, with the latency {latency:?} after {:?}\n{}",
            self.latency,
            self.log
        );
        (self.node, self.latency) = (node, latency);
    }
}

/// Asks again while the slot is busy: a plugin can ask for a restart at any moment.
fn when_free<P: Instance, T>(
    slot: &mut PluginSlot<P>,
    mut ask: impl FnMut(&mut PluginSlot<P>) -> Result<T, Error>,
) -> T {
    let start = Instant::now();
    loop {
        match ask(slot) {
            Ok(asked) => return asked,
            Err(error) => assert_eq!(error.kind(), ErrorKind::Busy, "{error}"),
        }
        assert!(start.elapsed() < LIMIT, "it stays busy");
        while slot.try_next_event().is_some() {}
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn restore_state<P: Instance>(slot: &mut PluginSlot<P>, state: State) {
    let saved = SavedSlot {
        state: Some(state),
        ..SavedSlot::default()
    };
    let call = when_free(slot, |slot| slot.restore(&saved));
    slot.wait(call).expect("restored");
}

/// A life of [`STEPS`] steps from `seed`, on a slot that plays the highest key that is down.
fn live<P: Instance>(
    seed: u64,
    mut slot: PluginSlot<P>,
    load: &mut dyn FnMut() -> P,
    setup: &Setup,
    format: Format,
    is_in_a_server: bool,
    pushes: &mut Pushes,
) {
    let _seed = SeedSaid(seed);
    let start = Start::of(seed);
    let knobs = start.knobs();
    install(&mut slot, load());
    restore_state(&mut slot, start.state(spec::script::NOTES));
    let call = when_free(&mut slot, |slot| slot.configure(setup.clone()));
    slot.wait(call).expect("configured");
    let processor = slot.processor();
    let node = slot.node_epoch();
    let mut life = Life {
        slot,
        processor,
        load,
        setup: setup.clone(),
        format,
        is_in_a_server,
        random: Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15)),
        model: Model {
            knobs: Vec::new(),
            latency: Latency::ZERO,
            bypass: None,
            track: None,
            keys: BTreeSet::new(),
            is_pedal_down: false,
            notes: None,
        },
        saves: Vec::new(),
        node,
        latency: Latency::ZERO,
        start,
        knobs,
        log: format!("seed {seed}, {format}, in a server: {is_in_a_server}, {start:?}\n"),
        may_end_notes: true,
        bypass_refusals: 0,
        pushes: Pushes::default(),
        is_patient: seed.is_multiple_of(PATIENT),
    };
    life.first_save();
    if start == Start::Latency {
        life.may_end_notes = true;
        restore_state(&mut life.slot, start.state(spec::script::DELAY));
        life.model.latency = Latency::new(Samples::new(137)).expect("a latency");
        life.wait_for_latency();
        life.first_save();
        life.saves.swap(0, 1);
        life.restore_at(1);
        (life.node, life.latency) = (life.slot.node_epoch(), Latency::ZERO);
    }
    for _ in 0..STEPS {
        life.step();
    }
    life.check();
    pushes.made += life.pushes.made;
    pushes.taken += life.pushes.taken;
}

/// Says the seed of a life that panics, also before it has steps to say.
struct SeedSaid(u64);

impl Drop for SeedSaid {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("the life of seed {}", self.0);
        }
    }
}

/// Most pushes to a plugin are taken: a slot that refused them all would agree with the model.
fn are_mostly_taken(pushes: &Pushes) {
    let Pushes { made, taken } = *pushes;
    assert!(taken * 10 >= made * 9, "{taken} of {made} pushes taken");
}

/// The seeds `SLOT_SEED` or `SLOT_LIVES` ask for.
fn seeds() -> std::ops::RangeInclusive<u64> {
    let number = |name: &str| std::env::var(name).ok()?.parse::<u64>().ok();
    match number("SLOT_SEED") {
        Some(seed) => seed..=seed,
        None => 1..=number("SLOT_LIVES").unwrap_or(LIVES),
    }
}

pub(crate) fn in_process_lives(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let mut pushes = Pushes::default();
    for seed in seeds() {
        let slot = PluginSlot::in_process(setup.clone(), notifiers(), test_host()).0;
        let mut load = || in_process(&files, format, &test_host());
        live(seed, slot, &mut load, &setup, format, false, &mut pushes);
    }
    are_mostly_taken(&pushes);
}

pub(crate) fn server_lives(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let server = server();
    let mut pushes = Pushes::default();
    for seed in seeds() {
        let slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
        let mut load = || in_server(&server, &files, format);
        live(seed, slot, &mut load, &setup, format, true, &mut pushes);
    }
    are_mostly_taken(&pushes);
}
