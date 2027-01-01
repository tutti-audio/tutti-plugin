//! After any order of acts on a value, once every call is answered and more blocks have run, the
//! controller, the processor, `value` and a save have the value of the newest act.
//!
//! The test plugin's window (VST 3, at the change of the track) gives `Gain` 0.125, and its preset
//! (CLAP) gives it 0.625.

use tutti_plugin_client::Timed;
use tutti_plugin_client::tutti_buffers::{MaxBlock, Planes, PlanesMut};
use tutti_plugin_client::tutti_param::ParamId;
use tutti_plugin_client::tutti_plugin_types::{
    Capacity, Layout, ParamChange, PresetLocation, Process, Setup, State, TrackInfo,
};
use tutti_plugin_client::tutti_units::{Normalized, SampleRate, Samples};
use tutti_plugin_client::{Controller, Error, Output, Processor, Reply, StatePurpose};
use tutti_plugin_db::Format;
use tutti_shared_plugin::transcript;

use crate::script::telling;
use crate::support::*;

const GAIN: ParamId = ParamId::new(0);
const EDIT_AT_TRACK: u8 = 102;
const EDITED: f64 = 0.125;
const PRESET: f64 = 0.625;

#[derive(Clone, Copy, Debug)]
enum Act {
    Set(u8),
    /// Pushed with the next block.
    Push(u8),
    Block,
    /// A change in the plugin's window (VST 3).
    Knob,
    /// A preset load that is not waited for (CLAP).
    Preset,
    Save,
    /// A restore of the last saved state, not waited for.
    Restore,
    /// Waits for the preset load or restore.
    Finish,
}

struct World {
    format: Format,
    controller: Controller,
    processor: Processor<f32>,
    newest: f64,
    queued: Option<f64>,
    saved: Option<(State, f64)>,
    preset: Option<Reply<()>>,
    restore: Option<Reply<Vec<(ParamId, Error)>>>,
}

fn normalized(k: u8) -> f64 {
    f64::from(k) / 64.0
}

impl World {
    fn block(&mut self) {
        if let Some(value) = self.queued.take() {
            let change = ParamChange {
                id: GAIN,
                value: Normalized::new(value).expect("in range"),
            };
            self.processor
                .push_param(Timed::new(Samples::ZERO, change))
                .expect("pushed");
            self.newest = value;
        }
        let layout = self.controller.activation().layout().clone();
        let silence = [0.0_f32; 64 * 8];
        let inputs: Vec<_> = layout
            .inputs()
            .iter()
            .flatten()
            .map(|map| {
                let channels = map.channels();
                Planes::new(&silence[..64 * channels.count()], channels).expect("planes")
            })
            .collect();
        let mut audio: Vec<_> = layout
            .outputs()
            .iter()
            .flatten()
            .map(|map| (vec![0.0_f32; 64 * map.channels().count()], map.channels()))
            .collect();
        let mut outputs: Vec<_> = audio
            .iter_mut()
            .map(|(samples, channels)| PlanesMut::new(samples, *channels).expect("planes"))
            .collect();
        let mut out = Output::new(&Capacity::default());
        self.processor
            .send(Process::new(Samples::new(64)).audio_in(&inputs))
            .expect("sent");
        self.processor
            .recv_deadline(std::time::Instant::now() + LIMIT, &mut outputs, &mut out)
            .expect("a reply");
    }

    fn is_loading(&self) -> bool {
        self.preset.is_some() || self.restore.is_some()
    }

    fn finish(&mut self) {
        if let Some(reply) = self.preset.take() {
            get(reply);
        }
        if let Some(reply) = self.restore.take() {
            get(reply);
        }
    }

    fn act(&mut self, act: Act) {
        match act {
            Act::Set(k) => {
                let value = Normalized::new(normalized(k)).expect("in range");
                self.controller.set(GAIN, value).expect("set");
                self.newest = value.get();
            }
            Act::Push(k) => self.queued = Some(normalized(k)),
            Act::Block => self.block(),
            // A window change during an unanswered load is in no order with it.
            Act::Knob if self.format == Format::Vst3 && !self.is_loading() => {
                get(self.controller.set_track(&TrackInfo::default()));
                self.newest = EDITED;
            }
            Act::Preset if self.format == Format::Clap && !self.is_loading() => {
                self.preset = Some(
                    self.controller
                        .load_preset(PresetLocation::Plugin, Some("pad")),
                );
                self.newest = PRESET;
            }
            Act::Save if !self.is_loading() => {
                let state = get(self.controller.save(StatePurpose::Project));
                self.saved = Some((state, self.newest));
            }
            Act::Restore if !self.is_loading() => {
                if let Some((state, value)) = &self.saved {
                    self.restore = Some(self.controller.restore(state, StatePurpose::Project));
                    self.newest = *value;
                }
            }
            Act::Finish => self.finish(),
            Act::Knob | Act::Preset | Act::Save | Act::Restore => {}
        }
    }
}

/// What differs from the newest act at rest, if anything does.
fn run(format: Format, acts: &[Act]) -> Option<String> {
    let plugin_files = PluginFiles::new();
    let server = server();
    let (mut plugin, _reports) = reported(&server, &plugin_files.shared(format), &host());
    let ports = get(plugin.ports());
    let setup = Setup::new(
        SampleRate::HZ_44100,
        MaxBlock::new(Samples::new(64)).expect("a block size"),
        Layout::default_for(&ports),
    );
    let (mut controller, processor) = get(plugin.activate::<f32>(setup));
    if format == Format::Vst3 {
        get(controller.restore(&telling(EDIT_AT_TRACK), StatePurpose::Project));
    }
    let mut world = World {
        format,
        controller,
        processor,
        newest: 0.0,
        queued: None,
        saved: None,
        preset: None,
        restore: None,
    };
    world.act(Act::Set(10));
    world.block();
    world.block();
    for &act in acts {
        world.act(act);
    }
    world.finish();
    // At rest: the controller has every value set, so that a block from here on brings the last.
    get(world.controller.value_to_text(GAIN, Normalized::MIN));
    for _ in 0..4 {
        world.block();
    }
    let newest = world.newest;
    let state = get(world.controller.save(StatePurpose::Project));
    let processor = transcript::parse(&state.component)
        .expect("a transcript")
        .values[GAIN.get() as usize];
    let value = get(world.controller.value(GAIN)).get();
    let saved = state
        .pending
        .iter()
        .find(|(id, _)| *id == GAIN)
        .map_or(processor, |&(_, value)| value.get());
    let pending = world.controller.pending();
    let is_newest = |of: f64| (of - newest).abs() < 1e-6;
    (!is_newest(value) || !is_newest(processor) || !is_newest(saved) || !pending.is_empty()).then(
        || {
            format!(
                "newest {newest}, value() {value}, processor {processor}, save {saved}, pending {pending:?}"
            )
        },
    )
}

#[test]
fn the_newest_act_is_what_stays_in_every_listed_order() {
    use Act::*;
    let orders: &[&[Act]] = &[
        // A window change after a push that has run.
        &[Push(50), Block, Knob],
        &[Knob, Push(50), Block, Knob],
        // A value set, and one pushed, while a preset load is unanswered.
        &[Preset, Set(50), Finish],
        &[Preset, Push(50), Block, Finish],
        &[Save, Set(51), Restore, Set(50), Finish],
        &[Save, Set(51), Restore, Push(50), Block, Finish],
        &[Set(40), Knob],
        &[Knob, Set(40)],
    ];
    let mut failed = Vec::new();
    for format in FORMATS {
        for acts in orders {
            if let Some(difference) = run(format, acts) {
                failed.push(format!("{format} {acts:?}: {difference}"));
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn the_newest_act_is_what_stays_in_drawn_orders() {
    const SCRIPTS: u64 = 80;
    let mut failed = Vec::new();
    for format in FORMATS {
        for seed in 0..SCRIPTS {
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut below = |n: u64| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state % n
            };
            for _ in 0..8 {
                below(2);
            }
            let length = 3 + below(7);
            let acts: Vec<Act> = (0..length)
                .map(|step| {
                    let k = 16 + u8::try_from(step).expect("a short script");
                    match below(14) {
                        0 | 1 => Act::Set(k),
                        2 | 3 => Act::Push(k),
                        4 | 5 => Act::Block,
                        6 | 7 => match format {
                            Format::Clap => Act::Preset,
                            _ => Act::Knob,
                        },
                        8 | 9 => Act::Save,
                        10 | 11 => Act::Restore,
                        _ => Act::Finish,
                    }
                })
                .collect();
            if let Some(difference) = run(format, &acts) {
                failed.push(format!("{format} seed {seed} {acts:?}: {difference}"));
            }
        }
    }
    assert!(
        failed.is_empty(),
        "{} differ, the first:\n{}",
        failed.len(),
        failed
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
