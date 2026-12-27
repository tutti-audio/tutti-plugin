//! The cases of a block's transport: what `Process::transport` tells the plugin, as the test plugin received it.
//!
//! Each figure is worked out here from the two headers: CLAP's `clap_event_transport` carries a position as a count of
//! `1 / 2^31` beat or second and a bar number counted from 0, VST 3's `ProcessContext` carries quarter notes as they
//! are and the project time in frames.

use crate::hosting::{Controller, Processor};
use assert_no_alloc::assert_no_alloc;
use tutti_buffers::{ChannelCount, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_midi1::channel_voice::NoteNumber;
use tutti_music::{BarNumber, BarPosition, TimeSignature};
use tutti_plugin_host::{Output, Process};
use tutti_plugin_types::ProcessError;
use tutti_plugin_types::{Capacity, ErrorKind, Event, Transport};
use tutti_shared_plugin::transcript::{Kind, field};
use tutti_units::{
    Beat, Bpm, Frame, FrameOffset, LoopRange, Losses, SampleRate, Samples, Velocity,
};

use crate::cases::{Case, CaseContext, configure, controller_transcripts, load};
use crate::process::{end, layout, on_audio_thread, records, setup};
use crate::{Format, spec};

const FRAMES: usize = 64;
/// One beat, or one second, of CLAP's fixed point.
const ONE: f64 = (1_u64 << 31) as f64;

/// The cases of the transport.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        (
            "a_transport_is_told_in_the_formats_fields",
            a_transport_is_told,
        ),
        (
            "the_bar_is_told_as_its_start_number_and_signature",
            the_bar_is_told,
        ),
        (
            "the_project_time_is_told_before_and_after_the_start",
            the_project_time_is_told,
        ),
        ("a_loop_is_told_while_it_is_on", a_loop_is_told),
        (
            "playing_and_recording_are_flags_of_their_own",
            playing_and_recording,
        ),
        (
            "what_the_app_does_not_know_is_not_flagged",
            what_is_not_known_is_not_flagged,
        ),
        (
            "a_block_without_a_transport_is_not_told_the_last",
            a_block_without_a_transport,
        ),
        (
            "the_steady_time_is_apart_from_the_project_time",
            the_steady_time_is_apart,
        ),
    ];
    match format {
        Format::Clap => list.extend([
            (
                "a_position_past_the_fixed_point_refuses_the_block",
                past_the_fixed_point as Case,
            ),
            (
                "a_transport_clap_cannot_carry_refuses_the_block",
                what_clap_cannot_carry as Case,
            ),
            (
                "the_loop_in_seconds_needs_a_tempo_and_a_beat",
                the_loop_in_seconds as Case,
            ),
        ]),
        Format::Vst3 => list.extend([(
            "a_position_that_is_not_finite_refuses_the_block",
            positions_in_vst3 as Case,
        )]),
        Format::Au => list.push((
            "a_position_that_is_not_finite_refuses_the_block",
            not_a_number,
        )),
    }
    list
}

/// What the plugin was given for one block: the state's flags, `None` for a null transport, and the fields.
#[derive(Debug, PartialEq)]
struct Told {
    flags: Option<u32>,
    values: Vec<(u32, f64)>,
}

impl Told {
    fn value(&self, field: u32) -> Option<f64> {
        self.values
            .iter()
            .find(|(id, _)| *id == field)
            .map(|(_, value)| *value)
    }

    /// The values of `fields`, `None` for one that was not valid.
    fn values_of<const N: usize>(&self, fields: [u32; N]) -> [Option<f64>; N] {
        fields.map(|field| self.value(field))
    }
}

/// Every block's transport, in order.
fn told(controller: &mut Controller) -> Vec<Told> {
    let mut blocks: Vec<Told> = Vec::new();
    for record in &controller_transcripts(controller)[0].records {
        match record.kind {
            Kind::Transport => blocks.push(Told {
                flags: (record.value == 1.0).then_some(record.id),
                values: Vec::new(),
            }),
            Kind::TransportValue => blocks
                .last_mut()
                .expect("a value follows its transport")
                .values
                .push((record.id, record.value)),
            _ => {}
        }
    }
    blocks
}

fn activated_at(context: &CaseContext<'_>, rate: SampleRate) -> (Controller, Processor<f32>) {
    let mut plugin = load(context);
    configure(&mut plugin, 0);
    let mut setup = setup(layout(context, false));
    setup.sample_rate = rate;
    plugin
        .activate::<f32>(setup)
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"))
}

/// One block on an audio thread, inside `assert_no_alloc`.
fn run(
    processor: &mut Processor<f32>,
    steady: Option<u64>,
    transport: Option<Transport>,
) -> Result<(), ProcessError> {
    on_audio_thread(|| {
        let input = [0.0_f32; 2 * FRAMES];
        let mut output = [0.0_f32; 2 * FRAMES];
        let ins = [Planes::new(&input, ChannelCount::STEREO).expect("planes")];
        let mut outs = [PlanesMut::new(&mut output, ChannelCount::STEREO).expect("planes")];
        let mut out = Output::new(&Capacity::default());
        let mut block = Process::<f32>::new(Samples::new(FRAMES))
            .audio_in(&ins)
            .audio_out(&mut outs);
        if let Some(time) = steady {
            block = block.steady_time(Frame::new(time));
        }
        if let Some(transport) = transport {
            block = block.transport(transport);
        }
        assert_no_alloc(|| processor.process(block, &mut out)).map(drop)
    })
}

/// What the plugin was given for each of `blocks`, run one after another at `rate`.
fn telling(context: &CaseContext<'_>, rate: SampleRate, blocks: &[Option<Transport>]) -> Vec<Told> {
    let (mut controller, mut processor) = activated_at(context, rate);
    for transport in blocks {
        run(&mut processor, None, *transport).expect("a block");
    }
    let told = told(&mut controller);
    assert_eq!(told.len(), blocks.len(), "one transport per block");
    end(controller, processor);
    told
}

fn one(context: &CaseContext<'_>, transport: Transport) -> Told {
    telling(context, SampleRate::HZ_48000, &[Some(transport)]).remove(0)
}

fn bar_at(beats: u32, note: u32, beat: f64) -> BarPosition {
    TimeSignature::from_numbers(beats, note)
        .expect("a signature")
        .bar_at(Beat::new(beat))
}

fn bpm(value: f64) -> Bpm {
    Bpm::new(value).expect("a tempo")
}

fn loop_of(start: f64, end: f64) -> LoopRange {
    LoopRange::new(Beat::new(start), Beat::new(end)).expect("a loop")
}

/// Playing at 120 bpm in 4/4 at beat 3.5, 10 seconds into the project, looping over beats 2 to 6.
fn everything() -> Transport {
    Transport {
        playing: true,
        recording: true,
        loop_range: Some(loop_of(2.0, 6.0)),
        tempo: Some(bpm(120.0)),
        bar: Some(bar_at(4, 4, 3.5)),
        beat: Some(Beat::new(3.5)),
        project_time: Some(FrameOffset::new(480_000)),
    }
}

/// 120 bpm, 4/4, beat 3.5: every field and flag, and nothing else.
fn a_transport_is_told(context: &CaseContext<'_>) {
    let transport = Transport {
        playing: true,
        tempo: Some(bpm(120.0)),
        bar: Some(bar_at(4, 4, 3.5)),
        beat: Some(Beat::new(3.5)),
        ..Transport::default()
    };
    let got = one(context, transport);
    let expected = match context.format {
        Format::Clap => {
            use spec::transport::clap;
            Told {
                flags: Some(
                    clap::HAS_TEMPO | clap::HAS_SIGNATURE | clap::HAS_BEATS | clap::PLAYING,
                ),
                values: vec![
                    (field::TEMPO, 120.0),
                    (field::TEMPO_INCREMENT, 0.0),
                    (field::SIGNATURE_NUMERATOR, 4.0),
                    (field::SIGNATURE_DENOMINATOR, 4.0),
                    (field::BEATS, 3.5 * ONE),
                    (field::BAR_START, 0.0),
                    (field::BAR_NUMBER, 0.0),
                    (field::LOOP_START_BEATS, 0.0),
                    (field::LOOP_END_BEATS, 0.0),
                ],
            }
        }
        Format::Vst3 => {
            use spec::transport::vst3;
            Told {
                flags: Some(
                    vst3::PLAYING
                        | vst3::SYSTEM_TIME
                        | vst3::MUSIC
                        | vst3::TEMPO
                        | vst3::BAR
                        | vst3::SIGNATURE,
                ),
                values: vec![
                    (field::SAMPLE_RATE, 48_000.0),
                    (field::PROJECT_SAMPLES, 0.0),
                    (field::TEMPO, 120.0),
                    (field::SIGNATURE_NUMERATOR, 4.0),
                    (field::SIGNATURE_DENOMINATOR, 4.0),
                    (field::BEATS, 3.5),
                    (field::BAR_START, 0.0),
                ],
            }
        }
        // The musical context and the state, all of each.
        Format::Au => {
            use spec::transport::au;
            Told {
                flags: Some(au::CHANGED | au::MOVING),
                values: vec![
                    (field::TEMPO, 120.0),
                    (field::SIGNATURE_NUMERATOR, 4.0),
                    (field::SIGNATURE_DENOMINATOR, 4.0),
                    (field::BEATS, 3.5),
                    // Half a beat at 120 bpm and 48 kHz.
                    (field::SAMPLES_TO_NEXT_BEAT, 12_000.0),
                    (field::BAR_START, 0.0),
                    (field::PROJECT_SAMPLES, 0.0),
                    (field::LOOP_START_BEATS, 0.0),
                    (field::LOOP_END_BEATS, 0.0),
                ],
            }
        }
    };
    assert_eq!(got, expected);
}

/// The bar a beat is in: CLAP numbers the first 0, and a bar of 7/8 is 3.5 quarter notes long.
fn the_bar_is_told(context: &CaseContext<'_>) {
    // Signature, beat, the start of its bar, the bar counted from 0.
    for (beats, note, beat, start, index) in [
        (4, 4, 9.5, 8.0, 2.0),
        (7, 8, 7.5, 7.0, 2.0),
        (3, 4, 3.0, 3.0, 1.0),
        (4, 4, -1.0, -4.0, -1.0),
    ] {
        let got = one(
            context,
            Transport {
                bar: Some(bar_at(beats, note, beat)),
                beat: Some(Beat::new(beat)),
                // An Audio Unit is given a musical context only when a tempo is known.
                tempo: (context.format == Format::Au).then(|| bpm(120.0)),
                ..Transport::default()
            },
        );
        let signature = got.values_of([field::SIGNATURE_NUMERATOR, field::SIGNATURE_DENOMINATOR]);
        assert_eq!(signature, [Some(f64::from(beats)), Some(f64::from(note))]);
        let place = got.values_of([field::BEATS, field::BAR_START, field::BAR_NUMBER]);
        let expected = match context.format {
            Format::Clap => [Some(beat * ONE), Some(start * ONE), Some(index)],
            Format::Vst3 | Format::Au => [Some(beat), Some(start), None],
        };
        assert_eq!(place, expected, "{beats}/{note} at beat {beat}");
    }
}

/// The project time: VST 3 the frames, CLAP the seconds at the activation's rate, negative in the pre-roll.
fn the_project_time_is_told(context: &CaseContext<'_>) {
    for (rate, frames, seconds) in [
        (SampleRate::HZ_48000, -48_000, -1.0),
        (SampleRate::HZ_44100, 44_100, 1.0),
        (SampleRate::HZ_44100, -22_050, -0.5),
    ] {
        let transport = Transport {
            project_time: Some(FrameOffset::new(frames)),
            ..Transport::default()
        };
        let got = telling(context, rate, &[Some(transport)]).remove(0);
        match context.format {
            Format::Clap => {
                assert_eq!(got.flags, Some(spec::transport::clap::HAS_SECONDS));
                assert_eq!(got.value(field::SECONDS), Some(seconds * ONE));
            }
            Format::Vst3 => {
                assert_eq!(got.value(field::PROJECT_SAMPLES), Some(frames as f64));
                assert_eq!(got.value(field::SAMPLE_RATE), Some(rate.get()));
            }
            Format::Au => {
                assert_eq!(got.value(field::PROJECT_SAMPLES), Some(frames as f64));
            }
        }
    }
}

/// A loop over beats 4 to 12 at beat 6 of 120 bpm, 10 s into the project: in seconds it starts 2 beats (1 s) back and
/// ends 6 beats (3 s) on. The next block has it off.
fn a_loop_is_told(context: &CaseContext<'_>) {
    let on = Transport {
        loop_range: Some(loop_of(4.0, 12.0)),
        tempo: Some(bpm(120.0)),
        bar: Some(bar_at(4, 4, 6.0)),
        beat: Some(Beat::new(6.0)),
        project_time: Some(FrameOffset::new(480_000)),
        ..Transport::default()
    };
    let off = Transport {
        loop_range: None,
        ..on
    };
    let got = telling(context, SampleRate::HZ_48000, &[Some(on), Some(off)]);
    let loops = |told: &Told| {
        told.values_of([
            field::LOOP_START_BEATS,
            field::LOOP_END_BEATS,
            field::LOOP_START_SECONDS,
            field::LOOP_END_SECONDS,
        ])
    };
    match context.format {
        Format::Clap => {
            use spec::transport::clap;
            let flags = clap::HAS_TEMPO | clap::HAS_SIGNATURE | clap::HAS_BEATS | clap::HAS_SECONDS;
            assert_eq!(got[0].flags, Some(flags | clap::LOOP));
            assert_eq!(
                loops(&got[0]),
                [4.0, 12.0, 9.0, 13.0].map(|at| Some(at * ONE))
            );
            assert_eq!(got[1].flags, Some(flags));
            assert_eq!(loops(&got[1]), [Some(0.0); 4]);
        }
        Format::Vst3 => {
            use spec::transport::vst3;
            let cycle = vst3::CYCLE_ACTIVE | vst3::CYCLE;
            assert_eq!(got[0].flags.map(|f| f & cycle), Some(cycle));
            assert_eq!(loops(&got[0]), [Some(4.0), Some(12.0), None, None]);
            assert_eq!(got[1].flags.map(|f| f & cycle), Some(0));
            assert_eq!(loops(&got[1]), [None; 4]);
        }
        Format::Au => {
            let cycling = spec::transport::au::CYCLING;
            assert_eq!(got[0].flags.map(|f| f & cycling), Some(cycling));
            assert_eq!(loops(&got[0]), [Some(4.0), Some(12.0), None, None]);
            assert_eq!(got[1].flags.map(|f| f & cycling), Some(0));
            assert_eq!(loops(&got[1]), [Some(0.0), Some(0.0), None, None]);
        }
    }
}

fn playing_and_recording(context: &CaseContext<'_>) {
    let playing = Transport {
        playing: true,
        ..Transport::default()
    };
    let recording = Transport {
        recording: true,
        ..Transport::default()
    };
    let got = telling(
        context,
        SampleRate::HZ_48000,
        &[Some(Transport::default()), Some(playing), Some(recording)],
    );
    let (none, play, record) = match context.format {
        Format::Clap => (
            0,
            spec::transport::clap::PLAYING,
            spec::transport::clap::RECORDING,
        ),
        Format::Vst3 => {
            use spec::transport::vst3;
            (
                vst3::SYSTEM_TIME,
                vst3::SYSTEM_TIME | vst3::PLAYING,
                vst3::SYSTEM_TIME | vst3::RECORDING,
            )
        }
        // Each block starts or stops, which is a change.
        Format::Au => {
            use spec::transport::au;
            (
                au::CHANGED,
                au::CHANGED | au::MOVING,
                au::CHANGED | au::RECORDING,
            )
        }
    };
    let flags: Vec<Option<u32>> = got.iter().map(|told| told.flags).collect();
    assert_eq!(flags, [Some(none), Some(play), Some(record)]);
}

/// Takes one thing out of a transport.
type Forget = fn(&mut Transport);

/// Each thing the app leaves unknown leaves the flags of that thing unset, and no other.
fn what_is_not_known_is_not_flagged(context: &CaseContext<'_>) {
    let table: [(&str, Forget); 7] = [
        ("playing", |t| t.playing = false),
        ("recording", |t| t.recording = false),
        ("loop_range", |t| t.loop_range = None),
        ("tempo", |t| t.tempo = None),
        ("bar", |t| t.bar = None),
        ("beat", |t| t.beat = None),
        ("project_time", |t| t.project_time = None),
    ];
    let mut blocks = vec![Some(everything())];
    blocks.extend(table.map(|(_, forget)| {
        let mut transport = everything();
        forget(&mut transport);
        Some(transport)
    }));
    let got = telling(context, SampleRate::HZ_48000, &blocks);
    let (all, unset): (u32, [u32; 7]) = match context.format {
        Format::Clap => {
            use spec::transport::clap;
            (
                clap::HAS_TEMPO
                    | clap::HAS_BEATS
                    | clap::HAS_SECONDS
                    | clap::HAS_SIGNATURE
                    | clap::PLAYING
                    | clap::RECORDING
                    | clap::LOOP,
                [
                    clap::PLAYING,
                    clap::RECORDING,
                    clap::LOOP,
                    clap::HAS_TEMPO,
                    clap::HAS_SIGNATURE | clap::HAS_BEATS,
                    clap::HAS_BEATS,
                    clap::HAS_SECONDS,
                ],
            )
        }
        Format::Vst3 => {
            use spec::transport::vst3;
            (
                vst3::SYSTEM_TIME
                    | vst3::PLAYING
                    | vst3::RECORDING
                    | vst3::CYCLE_ACTIVE
                    | vst3::CYCLE
                    | vst3::TEMPO
                    | vst3::BAR
                    | vst3::SIGNATURE
                    | vst3::MUSIC,
                [
                    vst3::PLAYING,
                    vst3::RECORDING,
                    vst3::CYCLE_ACTIVE | vst3::CYCLE,
                    vst3::TEMPO,
                    vst3::BAR | vst3::SIGNATURE,
                    vst3::MUSIC,
                    // The project time is always valid: an unknown one is 0, below.
                    0,
                ],
            )
        }
        // The tempo, the meter and the position are no flags of the state.
        Format::Au => {
            use spec::transport::au;
            (
                au::MOVING | au::RECORDING | au::CYCLING,
                [au::MOVING, au::RECORDING, au::CYCLING, 0, 0, 0, 0],
            )
        }
    };
    // Whether an Audio Unit's transport changed is the follower's to say, and is checked on its own.
    let changed = match context.format {
        Format::Clap | Format::Vst3 => 0,
        Format::Au => spec::transport::au::CHANGED,
    };
    let got: Vec<Told> = got
        .into_iter()
        .map(|told| Told {
            flags: told.flags.map(|flags| flags & !changed),
            ..told
        })
        .collect();
    assert_eq!(got[0].flags, Some(all), "everything known");
    for ((name, _), (told, unset)) in table.iter().zip(got[1..].iter().zip(unset)) {
        assert_eq!(told.flags, Some(all & !unset), "without {name}");
    }
    if context.format == Format::Vst3 {
        assert_eq!(got[0].value(field::PROJECT_SAMPLES), Some(480_000.0));
        assert_eq!(got[7].value(field::PROJECT_SAMPLES), Some(0.0));
    }
    if context.format == Format::Au {
        assert_eq!(got[4].value(field::TEMPO), None, "no tempo, no context");
        assert_eq!(got[7].value(field::PROJECT_SAMPLES), Some(0.0));
    }
}

/// A block given no transport: CLAP's is null and VST 3's is stopped at 0 with nothing known, whatever the block before
/// was given.
fn a_block_without_a_transport(context: &CaseContext<'_>) {
    let got = telling(
        context,
        SampleRate::HZ_48000,
        &[None, Some(everything()), None],
    );
    let expected = || match context.format {
        Format::Clap => Told {
            flags: None,
            values: Vec::new(),
        },
        Format::Vst3 => Told {
            flags: Some(spec::transport::vst3::SYSTEM_TIME),
            values: vec![
                (field::SAMPLE_RATE, 48_000.0),
                (field::PROJECT_SAMPLES, 0.0),
            ],
        },
        // The unit's asks are not answered.
        Format::Au => Told {
            flags: None,
            values: Vec::new(),
        },
    };
    assert_eq!(got[0], expected());
    assert_eq!(got[2], expected());
}

/// The steady time goes forward while the project time jumps back, and each is told as it is.
fn the_steady_time_is_apart(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = activated_at(context, SampleRate::HZ_48000);
    for (steady, project) in [(1000, -5), (1064, 96_000), (1128, 0)] {
        let transport = Transport {
            project_time: Some(FrameOffset::new(project)),
            ..Transport::default()
        };
        run(&mut processor, Some(steady), Some(transport)).expect("a block");
    }
    let blocks = records(&controller_transcripts(&mut controller)[0], Kind::Block);
    assert_eq!(blocks, [(64, 1000.0), (64, 1064.0), (64, 1128.0)]);
    let got = told(&mut controller);
    match context.format {
        Format::Clap => {
            let seconds: Vec<_> = got.iter().map(|t| t.value(field::SECONDS)).collect();
            let expected = [-5.0 / 48_000.0, 2.0, 0.0].map(|s: f64| Some((s * ONE).round()));
            assert_eq!(seconds, expected);
        }
        Format::Vst3 => {
            let times: Vec<_> = got
                .iter()
                .map(|t| t.values_of([field::CONTINUOUS_SAMPLES, field::PROJECT_SAMPLES]))
                .collect();
            assert_eq!(
                times,
                [[1000.0, -5.0], [1064.0, 96_000.0], [1128.0, 0.0]].map(|t| t.map(Some))
            );
        }
        // The steady time is the block's sample time, checked above.
        Format::Au => {
            let times: Vec<_> = got
                .iter()
                .map(|t| t.value(field::PROJECT_SAMPLES))
                .collect();
            assert_eq!(times, [-5.0, 96_000.0, 0.0].map(Some));
        }
    }
    end(controller, processor);
}

/// Runs a block with `transport` that must be refused before the plugin is called, with the event pushed for it
/// dropped.
fn refused(
    controller: &mut Controller,
    processor: &mut Processor<f32>,
    transport: Transport,
    why: &str,
) {
    let calls = |controller: &mut Controller| {
        records(&controller_transcripts(controller)[0], Kind::Block).len()
    };
    let (before, counts) = (calls(controller), processor.counts());
    let note = Event::NoteOn {
        port: 0,
        channel: 0,
        key: NoteNumber::new(60).expect("a key"),
        velocity: Velocity::new(0.5).expect("a velocity"),
        id: None,
    };
    processor
        .push_event(Timed::new(Samples::ZERO, note))
        .expect("the event is pushed");
    let error = run(processor, None, Some(transport)).expect_err(why);
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{why}: {error}");
    assert_eq!(calls(controller), before, "{why}: the plugin was called");
    let after = processor.counts();
    let lost = |count: Losses| count + Losses::refused(1);
    assert_eq!(after.blocks_lost, lost(counts.blocks_lost), "{why}");
    assert_eq!(
        after.input_events_lost,
        lost(counts.input_events_lost),
        "{why}"
    );
    // The next block runs, without the refused block's event.
    run(processor, None, Some(everything())).expect("the next block");
    assert_eq!(calls(controller), before + 1, "{why}");
}

fn at_beat(beat: f64) -> Transport {
    Transport {
        beat: Some(Beat::new(beat)),
        bar: Some(bar_at(4, 4, 0.0)),
        ..Transport::default()
    }
}

/// CLAP's fixed point ends below 2^32 beats: 2^32 is refused, and the `f64` before it is carried.
fn past_the_fixed_point(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = activated_at(context, SampleRate::HZ_48000);
    let end_of_range = (1_u64 << 32) as f64;
    refused(
        &mut controller,
        &mut processor,
        at_beat(end_of_range),
        "2^32",
    );
    run(
        &mut processor,
        None,
        Some(at_beat(end_of_range.next_down())),
    )
    .expect("the last beat");
    let got = told(&mut controller);
    // The `f64` before 2^32 is 2^32 - 2^-21 beats, which is 2^63 - 2^10 units.
    assert_eq!(
        got.last().and_then(|told| told.value(field::BEATS)),
        Some((1_u64 << 63) as f64 - 1024.0)
    );
    end(controller, processor);
}

fn what_clap_cannot_carry(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = activated_at(context, SampleRate::HZ_48000);
    let bar = bar_at(4, 4, 0.0);
    let numbered = |index: i64| Transport {
        bar: Some(BarPosition {
            bar: BarNumber::from_index(index),
            ..bar
        }),
        ..at_beat(0.0)
    };
    let cases = [
        ("a NaN beat", at_beat(f64::NAN)),
        (
            "a NaN beat with no bar",
            Transport {
                bar: None,
                ..at_beat(f64::NAN)
            },
        ),
        (
            "an infinite bar start with no beat",
            Transport {
                beat: None,
                bar: Some(BarPosition {
                    bar_start: Beat::new(f64::INFINITY),
                    ..bar
                }),
                ..Transport::default()
            },
        ),
        ("a bar past i32", numbered(i64::from(i32::MAX) + 1)),
        ("a bar before i32", numbered(i64::from(i32::MIN) - 1)),
        (
            "a loop end past the range",
            Transport {
                loop_range: Some(loop_of(0.0, 1e10)),
                ..at_beat(0.0)
            },
        ),
        (
            "a project time past the range",
            Transport {
                project_time: Some(FrameOffset::new(i64::MAX)),
                ..Transport::default()
            },
        ),
    ];
    for (why, transport) in cases {
        refused(&mut controller, &mut processor, transport, why);
    }
    for index in [i32::MIN, i32::MAX] {
        run(&mut processor, None, Some(numbered(i64::from(index)))).expect("an i32 bar");
        let got = told(&mut controller);
        assert_eq!(
            got.last().and_then(|told| told.value(field::BAR_NUMBER)),
            Some(f64::from(index))
        );
    }
    end(controller, processor);
}

/// The loop in seconds is left out without a tempo or a beat to work it from, and the rest is told.
fn the_loop_in_seconds(context: &CaseContext<'_>) {
    use spec::transport::clap;
    let no_tempo = Transport {
        tempo: None,
        ..everything()
    };
    let no_beat = Transport {
        beat: None,
        ..everything()
    };
    let no_bar = Transport {
        bar: None,
        ..everything()
    };
    let got = telling(
        context,
        SampleRate::HZ_48000,
        &[Some(no_tempo), Some(no_beat), Some(no_bar)],
    );
    let seconds = |told: &Told| {
        told.values_of([
            field::SECONDS,
            field::LOOP_START_SECONDS,
            field::LOOP_END_SECONDS,
        ])
        .map(|value| value.map(|v| v / ONE))
    };
    assert_eq!(seconds(&got[0]), [Some(10.0), Some(0.0), Some(0.0)]);
    assert_eq!(got[0].value(field::LOOP_START_BEATS), Some(2.0 * ONE));
    assert_eq!(seconds(&got[1]), [Some(10.0), Some(0.0), Some(0.0)]);
    assert_eq!(got[1].value(field::BEATS), None, "no beats timeline");
    // Beat 3.5 is 1.5 beats past the loop's start and 2.5 before its end, at 0.5 s a beat.
    assert_eq!(seconds(&got[2]), [Some(10.0), Some(9.25), Some(11.25)]);
    for told in &got {
        assert_eq!(told.flags.map(|f| f & clap::LOOP), Some(clap::LOOP));
    }
}

fn not_a_number(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = activated_at(context, SampleRate::HZ_48000);
    refused(
        &mut controller,
        &mut processor,
        at_beat(f64::NAN),
        "a NaN beat",
    );
    end(controller, processor);
}

/// VST 3 carries quarter notes as doubles and samples as `int64`, so 2^32 beats is exact and only a position that is
/// not finite refuses the block.
fn positions_in_vst3(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = activated_at(context, SampleRate::HZ_48000);
    let far = (1_u64 << 32) as f64;
    let transport = Transport {
        project_time: Some(FrameOffset::new(-(1 << 52))),
        ..at_beat(far)
    };
    run(&mut processor, None, Some(transport)).expect("a far block");
    let got = told(&mut controller).remove(0);
    assert_eq!(
        got.values_of([field::BEATS, field::PROJECT_SAMPLES]),
        [Some(far), Some(-((1_u64 << 52) as f64))]
    );
    refused(
        &mut controller,
        &mut processor,
        at_beat(f64::NAN),
        "a NaN beat",
    );
    let bar = Transport {
        bar: Some(BarPosition {
            bar_start: Beat::new(f64::INFINITY),
            ..bar_at(4, 4, 0.0)
        }),
        ..Transport::default()
    };
    refused(
        &mut controller,
        &mut processor,
        bar,
        "an infinite bar start",
    );
    end(controller, processor);
}
