//! A slot plays a plugin that does not take its sample type, by converting: the same sound as a
//! slot of the plugin's type, through fades and with the same tail, latency and silence flags.

use tutti_buffers::ChannelMap;
use tutti_buffers::Float;
use tutti_plugin_contract::spec;
use tutti_plugin_types::ProcessStatus;
use tutti_shared_plugin::transcript::Kind;
use tutti_units::Tail;

use super::*;

/// The input at `frame`: no `f32`, so that what has been through one shows.
fn signal(frame: usize) -> f64 {
    0.1 + 0.001 * frame as f64 + 1e-12
}

/// What one block was: the first channel of the first output, and what was said of it.
#[derive(Debug)]
struct Heard {
    samples: Vec<f64>,
    status: Option<ProcessStatus>,
    tail: Option<Tail>,
}

/// One block on a thread of its own, or the gap in its place.
fn heard<P: Instance, F: Float>(
    processor: &mut SlotProcessor<P, F>,
    layout: &Layout,
    input: &(impl Fn(usize) -> f64 + Sync),
) -> Heard {
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let sent: Vec<F> = (0..FRAMES * 8)
                .map(|at| F::from_f64(input(at % FRAMES)))
                .collect();
            let quiet = vec![F::ZERO; FRAMES * 8];
            let inputs: Vec<_> = layout
                .inputs()
                .iter()
                .flatten()
                .enumerate()
                .map(|(port, map)| {
                    // The main input alone: an aux input would be added to it.
                    let from = if port == 0 { &sent } else { &quiet };
                    let length = FRAMES * map.channels().count();
                    Planes::new(&from[..length], map.channels()).expect("planes")
                })
                .collect();
            let mut audio: Vec<_> = layout
                .outputs()
                .iter()
                .flatten()
                .map(|map| {
                    let length = FRAMES * map.channels().count();
                    (vec![F::ZERO; length], map.channels())
                })
                .collect();
            let mut outputs: Vec<_> = audio
                .iter_mut()
                .map(|(samples, channels)| PlanesMut::new(samples, *channels).expect("planes"))
                .collect();
            let mut out = Output::new(&Capacity::default());
            let (status, tail) = match processor.try_begin() {
                Ok(playing) => {
                    let tail = playing.tail();
                    let block = Process::new(Samples::new(FRAMES))
                        .audio_in(&inputs)
                        .audio_out(&mut outputs);
                    let deadline = Instant::now() + LIMIT;
                    // Converting allocates and frees nothing.
                    let status = assert_no_alloc::assert_no_alloc(|| {
                        playing.process_deadline(block, deadline, &mut out)
                    })
                    .expect("a block");
                    (Some(status), Some(tail))
                }
                Err(gap) => {
                    gap.fill(&mut outputs);
                    (None, None)
                }
            };
            let samples = audio[0].0[..FRAMES].iter().map(|s| s.to_f64()).collect();
            Heard {
                samples,
                status,
                tail,
            }
        });
        audio.join().expect("a block")
    })
}

/// `plugin.restore` of the test plugin's script `word`, before a slot has it.
fn scripted(word: u32) -> State {
    State::new(transcript::encode(&Saved {
        word,
        values: [0.5, 0.0, 0.0, 0.0, 0.0, 0.5],
        ..Saved::default()
    }))
}

fn load_here(files: &PluginFiles, format: Format, word: u32) -> host::Plugin {
    let mut plugin = in_process(files, format, &test_host());
    plugin
        .restore(&scripted(word), StatePurpose::Project)
        .expect("scripted");
    plugin
}

fn load_there(
    server: &Server,
    files: &PluginFiles,
    format: Format,
    word: u32,
) -> (tutti_plugin_client::Plugin, Reports) {
    let (mut plugin, reports) = in_server(server, files, format);
    plugin
        .restore(&scripted(word), StatePurpose::Project)
        .wait()
        .expect("scripted");
    (plugin, reports)
}

/// All that an app hears and is told of one run: playing, silence into a tail, a restart, the
/// plugin taken out and put back.
struct Run {
    blocks: Vec<Heard>,
    latency: Samples,
    is_converting: bool,
    /// The silent input ports the plugin was told of.
    silences: Vec<(u32, f64)>,
}

fn run<P: Instance, F: Float>(
    mut slot: PluginSlot<P, F>,
    mut load: impl FnMut() -> P,
    setup: &Setup,
) -> Run {
    let layout = &setup.layout;
    let call = slot
        .install(load())
        .unwrap_or_else(|refused| panic!("{refused}"));
    slot.wait(call).expect("installed");
    let latency = slot.activation().expect("active").layout().clone();
    assert_eq!(&latency, layout);
    let latency = slot.activation().expect("active").latency().get();
    let is_converting = slot.is_converting();
    let mut processor = slot.processor();
    let mut blocks = Vec::new();
    let mut play = |processor: &mut SlotProcessor<P, F>, count: usize, is_silent: bool| {
        for _ in 0..count {
            let input = |at| if is_silent { 0.0 } else { signal(at) };
            blocks.push(heard(processor, layout, &input));
        }
    };
    play(&mut processor, 5, false);
    play(&mut processor, 4, true);
    play(&mut processor, 2, false);
    let call = slot.configure(setup.clone()).expect("free");
    slot.wait(call).expect("configured");
    play(&mut processor, 3, false);
    let call = slot.save().expect("asked");
    let saved = slot.wait(call).expect("saved");
    let transcript =
        transcript::parse(&saved.state.expect("a state").component).expect("a transcript");
    let silences = transcript
        .records
        .iter()
        .filter(|record| record.kind == Kind::BusSilence)
        .map(|record| (record.id, record.value))
        .collect();
    let call = slot.remove().expect("free");
    slot.wait(call).expect("removed");
    play(&mut processor, 3, false);
    let call = slot
        .install(load())
        .unwrap_or_else(|refused| panic!("{refused}"));
    slot.wait(call).expect("installed");
    play(&mut processor, 4, false);
    Run {
        blocks,
        latency,
        is_converting,
        silences,
    }
}

/// `double` is an `f64` slot's run of a plugin that takes `f32` alone, `single` an `f32` slot's.
fn assert_the_same(double: &Run, single: &Run) {
    assert!(double.is_converting);
    assert!(!single.is_converting);
    assert_eq!(double.latency, single.latency);
    assert_eq!(double.silences, single.silences);
    assert!(!single.silences.is_empty(), "the silence was flagged");
    assert_eq!(double.blocks.len(), single.blocks.len());
    let mut whole = 0;
    for (at, (double, single)) in double.blocks.iter().zip(&single.blocks).enumerate() {
        assert_eq!(double.status, single.status, "block {at}");
        assert_eq!(double.tail, single.tail, "block {at}");
        for (d, s) in double.samples.iter().zip(&single.samples) {
            // A fade is computed in the slot's own type, so its last place can differ.
            assert!((d - s).abs() < 1e-5, "block {at}: {d} and {s}");
        }
        whole += usize::from(double.samples == single.samples);
    }
    // All but those of the fades are the plugin's own samples, unchanged.
    assert!(
        whole + 6 >= single.blocks.len(),
        "{whole} of {} alike",
        single.blocks.len()
    );
    assert!(
        single
            .blocks
            .iter()
            .any(|b| b.samples.iter().any(|&s| s != 0.0))
    );
}

fn an_f32_plugin_sounds_the_same_in_an_f64_slot(format: Format, word: u32) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let load = || load_here(&files, format, word | spec::script::NO_F64);
    let (notifiers_, tick) = Notifiers::new();
    std::thread::spawn(move || tick.expect("a tick").run());
    let double =
        PluginSlot::<host::Plugin, f64>::in_process(setup.clone(), &notifiers_, test_host());
    let single = PluginSlot::<host::Plugin>::in_process(setup.clone(), &notifiers_, test_host());
    assert_the_same(&run(double.0, load, &setup), &run(single.0, load, &setup));
}

fn an_f32_plugin_sounds_the_same_in_an_f64_slot_over_a_server(format: Format, word: u32) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let server = server();
    let load = || load_there(&server, &files, format, word | spec::script::NO_F64);
    let double = PluginSlot::<Served, f64>::new(setup.clone(), notifiers());
    let single = PluginSlot::<Served>::new(setup.clone(), notifiers());
    assert_the_same(&run(double, load, &setup), &run(single, load, &setup));
}

/// A plugin that takes `f64` is given it, and one that does not is given `f32`: which of the two
/// changes with the plugin.
fn the_type_follows_the_plugin<P: Instance>(
    mut slot: PluginSlot<P, f64>,
    mut load: impl FnMut(u32) -> P,
    setup: &Setup,
) {
    let layout = &setup.layout;
    let input = |_| 0.1;
    let native = 0.1_f64 + 1.0;
    let converted = f64::from(0.1_f32 + 1.0);
    assert_ne!(native, converted);
    let install = slot
        .install(load(0))
        .unwrap_or_else(|refused| panic!("{refused}"));
    slot.wait(install).expect("installed");
    assert!(!slot.is_converting());
    let mut processor = slot.processor();
    let last = |processor: &mut SlotProcessor<P, f64>| {
        for _ in 0..3 {
            heard(processor, layout, &input);
        }
        heard(processor, layout, &input).samples[FRAMES - 1]
    };
    assert_eq!(last(&mut processor), native);
    let call = slot
        .replace(load(spec::script::NO_F64), setup.clone())
        .unwrap_or_else(|refused| panic!("{refused}"));
    slot.wait(call).expect("replaced");
    assert!(slot.is_converting());
    assert_eq!(last(&mut processor), converted);
    let call = slot.configure(setup.clone()).expect("free");
    slot.wait(call).expect("configured");
    assert!(slot.is_converting());
    assert_eq!(last(&mut processor), converted);
    let call = slot
        .replace(load(0), setup.clone())
        .unwrap_or_else(|refused| panic!("{refused}"));
    slot.wait(call).expect("replaced");
    assert!(!slot.is_converting());
    assert_eq!(last(&mut processor), native);
}

/// An `f32` slot plays a plugin that takes `f64` alone, which VST 3 allows and CLAP does not.
fn an_f64_plugin_plays_in_an_f32_slot<P: Instance>(
    mut slot: PluginSlot<P>,
    load: P,
    setup: &Setup,
) {
    let call = slot
        .install(load)
        .unwrap_or_else(|refused| panic!("{refused}"));
    slot.wait(call).expect("installed");
    assert!(slot.is_converting());
    let mut processor = slot.processor();
    for _ in 0..3 {
        heard(&mut processor, &setup.layout, &|_| 0.1);
    }
    let last = heard(&mut processor, &setup.layout, &|_| 0.1).samples[FRAMES - 1];
    // The input as an `f32`, and the plugin's sum in `f64`, rounded once.
    assert_eq!(last, f64::from((f64::from(0.1_f32) + 1.0) as f32));
}

/// A CLAP plugin that refuses to switch a port for 64-bit audio it does not take is still given
/// `f32`, with a port left off.
fn a_port_left_off_does_not_stop_the_other_type<P: Instance>(
    mut slot: PluginSlot<P, f64>,
    load: P,
) {
    let install = slot
        .install(load)
        .unwrap_or_else(|refused| panic!("{refused}"));
    slot.wait(install).expect("installed");
    assert!(slot.is_converting());
}

/// A setup that leaves the aux input off.
fn without_aux(files: &PluginFiles) -> Setup {
    let mut plugin = in_process(files, Format::Clap, &test_host());
    let ports = plugin.ports().expect("ports");
    let mut setup = setup(files, Format::Clap);
    setup.layout = Layout::new(
        &ports,
        vec![Some(ChannelMap::STEREO), None],
        vec![Some(ChannelMap::STEREO)],
    )
    .expect("one entry per audio port");
    setup
}

/// A plugin that cannot be activated for either type: the error is the one that says why.
fn the_error_is_of_the_cause<P: Instance>(
    mut slot: PluginSlot<P, f64>,
    load: P,
    kind: ErrorKind,
    says: &str,
) {
    let install = slot
        .install(load)
        .unwrap_or_else(|refused| panic!("{refused}"));
    let error = slot.wait(install).expect_err("neither type will do");
    assert_eq!(error.kind(), kind, "{error}");
    let told = format!("{error:?}");
    assert!(told.contains(says), "{told}");
}

pub(crate) fn trials(trial: &mut impl FnMut(&str, Box<dyn FnOnce() + Send>)) {
    for format in [Format::Clap, Format::Vst3] {
        for (what, word) in [
            ("playing", 0),
            (
                "latency_and_tail",
                spec::script::DELAY | spec::script::INFINITE_TAIL,
            ),
        ] {
            trial(
                &format!("{format}::width::{what}_is_the_same_converted"),
                Box::new(move || an_f32_plugin_sounds_the_same_in_an_f64_slot(format, word)),
            );
            trial(
                &format!("{format}::server::width::{what}_is_the_same_converted"),
                Box::new(move || {
                    an_f32_plugin_sounds_the_same_in_an_f64_slot_over_a_server(format, word);
                }),
            );
        }
        trial(
            &format!("{format}::width::the_type_follows_the_plugin"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = setup(&files, format);
                let (notifiers, tick) = Notifiers::new();
                std::thread::spawn(move || tick.expect("a tick").run());
                let slot = PluginSlot::<host::Plugin, f64>::in_process(
                    setup.clone(),
                    &notifiers,
                    test_host(),
                );
                let load = |word| load_here(&files, format, word);
                the_type_follows_the_plugin(slot.0, load, &setup);
            }),
        );
        trial(
            &format!("{format}::server::width::the_type_follows_the_plugin"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = setup(&files, format);
                let server = server();
                let slot = PluginSlot::<Served, f64>::new(setup.clone(), notifiers());
                let load = |word| load_there(&server, &files, format, word);
                the_type_follows_the_plugin(slot, load, &setup);
            }),
        );
    }
    for in_server_too in [false, true] {
        let hosting = if in_server_too { "server::" } else { "" };
        trial(
            &format!("clap::{hosting}width::a_port_left_off_does_not_stop_the_other_type"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = without_aux(&files);
                let word = spec::script::NO_F64;
                if in_server_too {
                    let server = server();
                    let slot = PluginSlot::<Served, f64>::new(setup, notifiers());
                    let load = load_there(&server, &files, Format::Clap, word);
                    a_port_left_off_does_not_stop_the_other_type(slot, load);
                } else {
                    let slot = PluginSlot::<host::Plugin, f64>::in_process(
                        setup,
                        notifiers(),
                        test_host(),
                    );
                    let load = load_here(&files, Format::Clap, word);
                    a_port_left_off_does_not_stop_the_other_type(slot.0, load);
                }
            }),
        );
        // The first try fails on the sample type and the second on something else; or both on
        // the sample type, which only a VST 3 plugin can.
        for (name, format, word, kind, says) in [
            (
                "a_refusal",
                Format::Clap,
                spec::script::NO_F64 | spec::script::REFUSE_ACTIVATE,
                ErrorKind::Refused,
                "activate",
            ),
            (
                "neither_type",
                Format::Vst3,
                spec::script::NO_F64 | spec::script::NO_F32,
                ErrorKind::Unsupported,
                "samples of this type",
            ),
        ] {
            trial(
                &format!("{format}::{hosting}width::{name}_is_what_is_told"),
                Box::new(move || {
                    let files = PluginFiles::new();
                    let setup = setup(&files, format);
                    if in_server_too {
                        let server = server();
                        let slot = PluginSlot::<Served, f64>::new(setup, notifiers());
                        let load = load_there(&server, &files, format, word);
                        the_error_is_of_the_cause(slot, load, kind, says);
                    } else {
                        let slot = PluginSlot::<host::Plugin, f64>::in_process(
                            setup,
                            notifiers(),
                            test_host(),
                        );
                        let load = load_here(&files, format, word);
                        the_error_is_of_the_cause(slot.0, load, kind, says);
                    }
                }),
            );
        }
    }
    trial(
        "vst3::width::an_f64_plugin_plays_in_an_f32_slot",
        Box::new(|| {
            let files = PluginFiles::new();
            let setup = setup(&files, Format::Vst3);
            let (notifiers, tick) = Notifiers::new();
            std::thread::spawn(move || tick.expect("a tick").run());
            let slot =
                PluginSlot::<host::Plugin>::in_process(setup.clone(), &notifiers, test_host());
            let load = load_here(&files, Format::Vst3, spec::script::NO_F32);
            an_f64_plugin_plays_in_an_f32_slot(slot.0, load, &setup);
        }),
    );
    trial(
        "vst3::server::width::an_f64_plugin_plays_in_an_f32_slot",
        Box::new(|| {
            let files = PluginFiles::new();
            let setup = setup(&files, Format::Vst3);
            let server = server();
            let slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
            let load = load_there(&server, &files, Format::Vst3, spec::script::NO_F32);
            an_f64_plugin_plays_in_an_f32_slot(slot, load, &setup);
        }),
    );
}
