//! The cases of the pushed events and parameter changes: `Processor::{push_event, push_param, reset}`, checked against
//! the notes and parameter changes the test plugin records it was given.

use std::num::NonZeroU32;

use crate::hosting::{Controller, Processor};
use assert_no_alloc::assert_no_alloc;
use tutti_buffers::{Planes, PlanesMut};
use tutti_events::Timed;
use tutti_midi1::U7;
use tutti_midi1::channel_voice::{Message, NoteNumber};
use tutti_midi1::control_change::ControllerNumber;
use tutti_plugin_host::{Output, Process};
use tutti_plugin_types::PushError;
use tutti_plugin_types::PushErrorKind;
use tutti_plugin_types::{
    Capacity, ErrorKind, Event, Expression, NoteId, ParamChange, ParamId, Setup,
};
use tutti_shared_plugin::transcript::{Kind, Saved, note_address};
use tutti_units::{Amplitude, Losses, Normalized, Samples, Semitones, Velocity};

use crate::cases::{
    Case, CaseContext, configure, configure_controller, controller_transcripts, load,
    trigger_plugin,
};
use crate::process::{Audio, block, end, layout, main_signal, on_audio_thread, setup};
use crate::spec::trigger;
use crate::{Format, spec};

pub(crate) const FRAMES: usize = 64;

/// The cases of the events.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        ("notes_arrive_at_their_offsets", notes_arrive),
        ("order_at_one_offset", the_order_at_one_offset),
        (
            "a_note_that_starts_and_stops_at_one_offset_stops",
            a_note_of_no_length,
        ),
        (
            "a_note_off_finds_a_note_without_an_id",
            ids_are_given_and_found,
        ),
        (
            "a_full_note_table_passes_notes_with_no_id",
            a_full_note_table,
        ),
        ("a_reset_stops_every_sounding_note", reset_stops_notes),
        (
            "a_block_that_does_not_run_keeps_the_note_table",
            a_failed_block_keeps_the_table,
        ),
        ("a_refused_push_gives_the_item_back", refused_pushes),
        ("a_push_past_the_capacity_is_refused", full_lists),
        (
            "an_event_past_the_blocks_frames_is_invalid_input",
            past_the_frames,
        ),
        ("a_change_is_a_step", a_change_is_a_step),
        (
            "changes_are_given_as_the_format_reads_a_step",
            changes_as_the_format_reads_them,
        ),
        changes_and_values_case(),
        ("pushes_and_blocks_allocate_nothing", nothing_allocates),
    ];
    if format == Format::Au {
        // Nothing tells two notes of one key apart in a packet, and in process a value of the controller's goes to the
        // unit at once, so only the processor's can wait. A server adds the case it leaves out.
        list.retain(|(name, _)| {
            !matches!(
                *name,
                "a_note_off_finds_a_note_without_an_id"
                    | "pushed_changes_go_before_set_values_wait"
            )
        });
    }
    list.extend(format_cases(format));
    list
}

pub(crate) fn changes_and_values_case() -> (&'static str, Case) {
    (
        "pushed_changes_go_before_set_values_wait",
        changes_and_values_share_room,
    )
}

fn format_cases(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        // A note end and a note port's dialects are CLAP's.
        Format::Clap => vec![
            ("a_note_the_plugin_ended_is_forgotten", a_note_end),
            (
                "a_parameter_with_no_range_is_refused",
                a_parameter_with_no_range,
            ),
            ("a_midi_only_port_is_given_notes_as_midi", a_midi_only_port),
        ],
        // A queue of points that are read as a line is VST 3's.
        Format::Vst3 => vec![(
            "a_change_starts_from_what_the_plugin_wrote",
            the_kept_value_follows_the_plugin,
        )],
        Format::Au => vec![
            (
                "a_parameter_with_no_range_is_refused",
                a_parameter_with_no_range,
            ),
            (
                "pushed_changes_go_before_a_processors_value",
                changes_and_a_processors_value,
            ),
            (
                "a_message_the_unit_refuses_is_counted",
                a_message_the_unit_refuses,
            ),
        ],
    }
}

/// An event or a parameter value as the test plugin recorded it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Seen {
    /// `on`, the address, the note id (-1 for none), the offset and the velocity.
    Note(bool, u32, i32, u32, f64),
    /// The parameter, the value as received and the offset.
    Param(u32, f64, u32),
    /// The port, the three bytes and the offset.
    Midi(u32, [u8; 3], u32),
    /// The port, the length, the first bytes and the offset.
    SysEx(u32, u32, Vec<u8>, u32),
    /// The format's expression id, the value, the note's address and id, and the offset.
    Expression(u32, f64, u32, i32, u32),
    /// VST 3 poly pressure: the note's address, the pressure, its id and the offset.
    Pressure(u32, f64, i32, u32),
    /// The parameter, the plain amount and the offset.
    Modulation(u32, f64, u32),
    /// The address, the note id (-1 for none) and the offset.
    Choke(u32, i32, u32),
    /// An Audio Unit's MIDI 2.0 channel voice message other than a note's start or end: the two words of its packet,
    /// and the offset.
    Ump(u32, u32, u32),
}

/// The test plugin's events and values, in the order it was given them.
fn seen(saved: &Saved) -> Vec<Seen> {
    let mut seen = Vec::new();
    let mut records = saved.records.iter();
    while let Some(record) = records.next() {
        match record.kind {
            Kind::NoteOn | Kind::NoteOff => {
                let at = records.next().expect("the offset follows a note").value;
                let velocity = records.next().expect("the velocity follows").value;
                seen.push(Seen::Note(
                    record.kind == Kind::NoteOn,
                    record.id,
                    record.value as i32,
                    at as u32,
                    velocity,
                ));
            }
            Kind::ParamIn => {
                let at = records.next().expect("the offset follows a value").value;
                seen.push(Seen::Param(record.id, record.value, at as u32));
            }
            Kind::Modulation => {
                let at = records.next().expect("the offset follows").value;
                seen.push(Seen::Modulation(record.id, record.value, at as u32));
            }
            Kind::NoteChoke => {
                let at = records.next().expect("the offset follows").value;
                seen.push(Seen::Choke(record.id, record.value as i32, at as u32));
            }
            Kind::Ump => {
                let _note = records.next().expect("the port follows");
                let at = records.next().expect("the offset follows").value;
                seen.push(Seen::Ump(record.id, record.value as u32, at as u32));
            }
            Kind::Midi => {
                let at = records.next().expect("the offset follows").value;
                let [_, status, first, second] = (record.value as u32).to_be_bytes();
                seen.push(Seen::Midi(record.id, [status, first, second], at as u32));
            }
            Kind::SysEx => {
                let mut bytes = Vec::new();
                let at = loop {
                    let next = records.next().expect("the offset follows the bytes");
                    if next.kind == Kind::EventAt {
                        break next.value;
                    }
                    bytes.extend_from_slice(&next.id.to_le_bytes()[..next.value as usize]);
                };
                seen.push(Seen::SysEx(
                    record.id,
                    record.value as u32,
                    bytes,
                    at as u32,
                ));
            }
            Kind::Expression | Kind::Pressure => {
                let note = records.next().expect("the note follows");
                let at = records.next().expect("the offset follows").value;
                let (id, at) = (note.value as i32, at as u32);
                seen.push(if record.kind == Kind::Expression {
                    Seen::Expression(record.id, record.value, note.id, id, at)
                } else {
                    Seen::Pressure(record.id, record.value, id, at)
                });
            }
            _ => {}
        }
    }
    seen
}

/// The note id the plugin is given for the app's `id`: Apple's interface carries MIDI 2.0 packets, whose notes have
/// none.
pub(crate) fn told_id(format: Format, id: i32) -> i32 {
    match format {
        Format::Clap | Format::Vst3 => id,
        Format::Au => -1,
    }
}

pub(crate) fn heard(controller: &mut Controller) -> Vec<Seen> {
    seen(&controller_transcripts(controller)[0])
}

/// `(on, key, note id, offset)` of each note, on port 0 and channel 0.
pub(crate) fn notes(controller: &mut Controller) -> Vec<(bool, u32, i32, u32)> {
    heard(controller)
        .into_iter()
        .filter_map(|seen| match seen {
            Seen::Note(on, address, id, at, _) => Some((on, address, id, at)),
            _ => None,
        })
        .collect()
}

/// `(parameter, value, offset)` of each value.
pub(crate) fn param_changes(controller: &mut Controller) -> Vec<(u32, f64, u32)> {
    heard(controller)
        .into_iter()
        .filter_map(|seen| match seen {
            Seen::Param(id, value, at) => Some((id, value, at)),
            _ => None,
        })
        .collect()
}

pub(crate) fn key(raw: u8) -> NoteNumber {
    NoteNumber::new(raw).expect("a key")
}

pub(crate) fn velocity(raw: f64) -> Velocity {
    Velocity::new(raw).expect("a velocity")
}

pub(crate) fn n(value: f64) -> Normalized {
    Normalized::new(value).expect("a normalized value")
}

pub(crate) fn on(raw: u8, id: Option<i32>) -> Event<'static> {
    Event::NoteOn {
        port: 0,
        channel: 0,
        key: key(raw),
        velocity: velocity(0.5),
        id: id.map(|id| NoteId::new(id).expect("an id")),
    }
}

pub(crate) fn off(raw: u8, id: Option<i32>) -> Event<'static> {
    Event::NoteOff {
        port: 0,
        channel: 0,
        key: key(raw),
        velocity: velocity(0.25),
        id: id.map(|id| NoteId::new(id).expect("an id")),
    }
}

pub(crate) fn event<'a>(at: usize, event: Event<'a>) -> Timed<Event<'a>> {
    Timed::new(Samples::new(at), event)
}

pub(crate) fn change(at: usize, id: u32, value: f64) -> Timed<ParamChange> {
    let change = ParamChange {
        id: ParamId::new(id),
        value: n(value),
    };
    Timed::new(Samples::new(at), change)
}

pub(crate) fn push(processor: &mut Processor<f32>, at: usize, what: Event<'_>) {
    processor
        .push_event(event(at, what))
        .unwrap_or_else(|e| panic!("push {what:?} at {at}: {e}"));
}

pub(crate) fn push_value(processor: &mut Processor<f32>, at: usize, id: u32, value: f64) {
    processor
        .push_param(change(at, id, value))
        .unwrap_or_else(|e| panic!("push {id} = {value} at {at}: {e}"));
}

/// The test plugin scripted with `word` and activated, with `change` made to the setup.
pub(crate) fn start_with(
    context: &CaseContext<'_>,
    word: u32,
    change: impl FnOnce(&mut Setup),
) -> (Controller, Processor<f32>) {
    let mut plugin = load(context);
    configure(&mut plugin, word);
    let mut setup = setup(layout(context, false));
    change(&mut setup);
    plugin
        .activate::<f32>(setup)
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"))
}

pub(crate) fn start(context: &CaseContext<'_>, word: u32) -> (Controller, Processor<f32>) {
    start_with(context, word, |_| {})
}

/// One block; the first output channel.
pub(crate) fn run(processor: &mut Processor<f32>) -> Vec<f32> {
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(processor, FRAMES, None, &inputs, &mut outputs).expect("a block");
    outputs[0].plane(0).to_vec()
}

/// Resets on an audio thread.
pub(crate) fn reset(processor: &mut Processor<f32>) {
    on_audio_thread(|| processor.reset()).expect("a reset");
}

pub(crate) fn count(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).expect("a count")
}

pub(crate) fn address(raw: u8) -> u32 {
    note_address(0, 0, u16::from(raw))
}

/// A note on channel 3 sounds from its note-on's offset to its note-off's, with its id and velocities, and nothing of
/// it is sent again with the next block.
fn notes_arrive(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::NOTES);
    let on_channel = |on: bool, velocity: Velocity| {
        let id = NoteId::new(7);
        let (port, channel, key) = (0, 3, key(60));
        if on {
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
        }
    };
    push(&mut processor, 10, on_channel(true, velocity(0.5)));
    push(&mut processor, 20, on_channel(false, velocity(0.25)));
    let out = run(&mut processor);
    let expected: Vec<f32> = (0..FRAMES)
        .map(|i| if (10..20).contains(&i) { 60.0 } else { 0.0 })
        .collect();
    assert_eq!(out, expected, "the key is down from 10 to 20");
    let at = note_address(0, 3, 60);
    let sent = [
        Seen::Note(true, at, told_id(context.format, 7), 10, 0.5),
        Seen::Note(false, at, told_id(context.format, 7), 20, 0.25),
    ];
    assert_eq!(heard(&mut controller), sent);
    run(&mut processor);
    assert_eq!(heard(&mut controller), sent, "sent once");
    assert_eq!(processor.counts().input_events_lost, Losses::ZERO);
    end(controller, processor);
}

/// A change at an offset comes before the notes there, and a note-off of a sounding note before a note-on, however they
/// were pushed: the layer's stated order. VST 3 gives values and events in separate lists, so only CLAP's one list
/// shows where a value falls among the notes.
fn the_order_at_one_offset(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    push(&mut processor, 0, on(60, Some(1)));
    run(&mut processor);
    push(&mut processor, 37, on(60, Some(2)));
    push(&mut processor, 37, off(60, Some(1)));
    push_value(&mut processor, 37, spec::id::GAIN, 0.25);
    run(&mut processor);
    let at = address(60);
    let note_off = Seen::Note(false, at, told_id(context.format, 1), 37, 0.25);
    let note_on = Seen::Note(true, at, told_id(context.format, 2), 37, 0.5);
    let value = Seen::Param(
        spec::id::GAIN,
        spec::sent(context.format, spec::id::GAIN, 0.25),
        37,
    );
    let all = heard(&mut controller);
    match context.format {
        Format::Clap => assert_eq!(all[1..], [value, note_off, note_on]),
        Format::Vst3 | Format::Au => {
            let notes: Vec<_> = all[1..]
                .iter()
                .filter(|s| matches!(s, Seen::Note(..)))
                .cloned()
                .collect();
            assert_eq!(notes, [note_off, note_on]);
            assert!(all.contains(&value), "{all:?}");
        }
    }
    end(controller, processor);
}

/// A note pushed to start and stop at one offset is started first: sent the other way round it would sound forever.
fn a_note_of_no_length(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    push(&mut processor, 5, on(62, None));
    push(&mut processor, 5, off(62, None));
    run(&mut processor);
    let all = notes(&mut controller);
    let id = all[0].2;
    match context.format {
        Format::Clap | Format::Vst3 => assert!(id >= 0, "the layer gave an id: {all:?}"),
        Format::Au => assert_eq!(id, -1, "{all:?}"),
    }
    assert_eq!(
        all,
        [(true, address(62), id, 5), (false, address(62), id, 5)]
    );
    reset(&mut processor);
    run(&mut processor);
    assert_eq!(notes(&mut controller).len(), 2, "nothing is left sounding");
    end(controller, processor);
}

/// Two notes on one key are told apart: each note-on with no id gets its own, a note-off with none takes the oldest's,
/// and a note-off with an id stops that one.
fn ids_are_given_and_found(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    push(&mut processor, 0, on(60, None));
    push(&mut processor, 1, on(60, None));
    push(&mut processor, 2, off(60, None));
    push(&mut processor, 3, off(60, None));
    run(&mut processor);
    let all = notes(&mut controller);
    let (first, second) = (all[0].2, all[1].2);
    assert!(first >= 0 && second >= 0 && first != second, "{all:?}");
    assert_eq!((all[2].2, all[3].2), (first, second), "oldest first");

    push(&mut processor, 0, on(61, Some(5)));
    push(&mut processor, 1, on(61, Some(6)));
    push(&mut processor, 2, off(61, Some(6)));
    push(&mut processor, 3, off(61, None));
    // Nothing sounds on this key: the note-off goes with no id.
    push(&mut processor, 4, off(62, None));
    run(&mut processor);
    let ids: Vec<i32> = notes(&mut controller)[4..].iter().map(|n| n.2).collect();
    assert_eq!(ids, [5, 6, 6, 5, -1]);
    end(controller, processor);
}

/// With room for one note, the second goes with no id, is counted, and a reset stops only the first.
fn a_full_note_table(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.notes = count(1);
    });
    push(&mut processor, 0, on(60, None));
    push(&mut processor, 1, on(61, None));
    run(&mut processor);
    let all = notes(&mut controller);
    assert_eq!(all[0].2 >= 0, context.format != Format::Au);
    assert_eq!(all[1].2, -1, "{all:?}");
    assert_eq!(processor.counts().notes_untracked, 1);
    reset(&mut processor);
    run(&mut processor);
    assert_eq!(
        notes(&mut controller)[2..],
        [(false, address(60), all[0].2, 0)]
    );
    end(controller, processor);
}

/// The next block after a reset begins with a note-off for each sounding note, at offset 0 and velocity 0, before what
/// was pushed for it; the block after sends none.
fn reset_stops_notes(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::NOTES);
    push(&mut processor, 0, on(60, Some(1)));
    push(&mut processor, 0, on(64, Some(2)));
    assert_eq!(run(&mut processor)[0], 64.0);
    push(&mut processor, 8, on(67, Some(3)));
    reset(&mut processor);
    let out = run(&mut processor);
    assert_eq!((out[7], out[8]), (0.0, 67.0));
    let after = heard(&mut controller)[2..].to_vec();
    assert_eq!(
        after,
        [
            Seen::Note(false, address(60), told_id(context.format, 1), 0, 0.0),
            Seen::Note(false, address(64), told_id(context.format, 2), 0, 0.0),
            Seen::Note(true, address(67), told_id(context.format, 3), 8, 0.5),
        ]
    );
    run(&mut processor);
    assert_eq!(heard(&mut controller).len(), 5, "stopped once");
    // A reset with no block between stops what still sounds, once.
    reset(&mut processor);
    reset(&mut processor);
    run(&mut processor);
    assert_eq!(
        notes(&mut controller)[5..],
        [(false, address(67), told_id(context.format, 3), 0)]
    );
    end(controller, processor);
}

/// A block the plugin fails takes what was pushed for it, counted, and leaves the table as it was: a note it was to
/// stop still sounds and one it was to start was never tracked. A reset then stops exactly the first.
fn a_failed_block_keeps_the_table(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    push(&mut processor, 0, on(60, Some(1)));
    run(&mut processor);
    configure_controller(&mut controller, spec::script::REFUSE_PROCESS);
    push(&mut processor, 0, off(60, None));
    push(&mut processor, 1, on(61, Some(2)));
    push_value(&mut processor, 2, spec::id::GAIN, 0.25);
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(&mut processor, FRAMES, None, &inputs, &mut outputs).expect_err("a failing block");
    assert_eq!(processor.counts().input_events_lost, Losses::refused(2));
    assert_eq!(processor.counts().input_params_lost, Losses::refused(1));
    configure_controller(&mut controller, 0);
    let before = heard(&mut controller).len();
    reset(&mut processor);
    run(&mut processor);
    assert_eq!(
        heard(&mut controller)[before..],
        [Seen::Note(
            false,
            address(60),
            told_id(context.format, 1),
            0,
            0.0
        )]
    );
    end(controller, processor);
}

#[track_caller]
pub(crate) fn assert_refused<T: PartialEq + std::fmt::Debug>(
    result: Result<(), PushError<T>>,
    kind: PushErrorKind,
    item: T,
) {
    let refused = result.expect_err("a refused push");
    assert_eq!(refused.kind(), kind, "{item:?}");
    assert_eq!(refused.into_inner(), item);
}

fn refused_pushes(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let p = &mut processor;
    let note = |port: u16, channel: u16| Event::NoteOn {
        port,
        channel,
        key: key(60),
        velocity: velocity(0.5),
        id: None,
    };
    let midi = |message| Event::Midi {
        port: 0,
        channel: 0,
        message,
    };
    let seven = U7::new(7).expect("a data byte");
    let expression = |port: u16, channel: u16, expression| Event::NoteExpression {
        port,
        channel,
        key: key(60),
        id: None,
        expression,
    };
    let bright = Expression::Brightness(n(0.5));
    let volume = |amplitude| Expression::Volume(Amplitude::new(amplitude).expect("an amplitude"));
    let tuning = |semitones| Expression::Tuning(Semitones::new(semitones));
    let sysex = |port| Event::SysEx {
        port,
        data: &[0xf0, 0xf7],
    };
    push(p, 10, on(60, Some(1)));
    let mut events = vec![
        (PushErrorKind::NoSuchPort, event(10, note(1, 0))),
        (PushErrorKind::NoSuchPort, event(10, sysex(1))),
        (
            PushErrorKind::NoSuchPort,
            event(10, expression(1, 0, bright)),
        ),
        (PushErrorKind::NoSuchChannel, event(10, note(0, 16))),
        (
            PushErrorKind::NoSuchChannel,
            event(10, expression(0, 16, bright)),
        ),
        (
            PushErrorKind::NoteAsMidi,
            event(
                10,
                midi(Message::NoteOn {
                    note: key(60),
                    velocity: seven,
                }),
            ),
        ),
        (
            PushErrorKind::NoteAsMidi,
            event(
                10,
                midi(Message::NoteOff {
                    note: key(60),
                    velocity: seven,
                }),
            ),
        ),
        // Both formats carry a volume of at most 4 and a tuning of at most 120 semitones.
        (
            PushErrorKind::OutOfRange,
            event(10, expression(0, 0, volume(4.5))),
        ),
        (
            PushErrorKind::OutOfRange,
            event(10, expression(0, 0, tuning(120.5))),
        ),
        (
            PushErrorKind::OutOfRange,
            event(10, expression(0, 0, tuning(-121.0))),
        ),
        // The largest block is 256 frames.
        (PushErrorKind::PastBlock, event(256, note(0, 0))),
        (PushErrorKind::Unsorted, event(9, note(0, 0))),
        (PushErrorKind::Unsorted, event(9, sysex(0))),
    ];
    // VST 3 has no event for a controller or a program change, and the test plugin maps no parameter to this one.
    events.extend(match context.format {
        Format::Clap | Format::Au => Vec::<(PushErrorKind, Timed<Event<'_>>)>::new(),
        Format::Vst3 => {
            let other = [
                Message::ControlChange {
                    controller: ControllerNumber::new(75).expect("a controller"),
                    value: seven,
                },
                Message::ProgramChange(seven),
            ];
            other
                .map(|message| (PushErrorKind::UnsupportedEvent, event(10, midi(message))))
                .to_vec()
        }
    });
    let not_a_number = event(10, expression(0, 0, tuning(f64::NAN)));
    let refused = p
        .push_event(not_a_number)
        .expect_err("a tuning that is no number");
    assert_eq!(refused.kind(), PushErrorKind::OutOfRange);
    // And the one that is no number, which equals nothing.
    let refused = events.len() as u64 + 1;
    for (kind, item) in events {
        assert_refused(p.push_event(item), kind, item);
    }
    push_value(p, 10, spec::id::MODE, 1.0);
    let mut changes = vec![
        (PushErrorKind::NoSuchParam, change(10, 99, 0.5)),
        (PushErrorKind::ReadOnly, change(10, spec::id::METER, 0.5)),
        (PushErrorKind::PastBlock, change(256, spec::id::GAIN, 0.5)),
        (PushErrorKind::Unsorted, change(9, spec::id::GAIN, 0.5)),
    ];
    // VST 3 reads a hidden parameter as read-only; CLAP says no such thing.
    let hidden: Option<(PushErrorKind, Timed<ParamChange>)> = match context.format {
        Format::Clap | Format::Au => None,
        Format::Vst3 => Some((PushErrorKind::ReadOnly, change(10, spec::id::HIDDEN, 0.5))),
    };
    changes.extend(hidden);
    let refused_changes = changes.len() as u64;
    for (kind, item) in changes {
        assert_refused(p.push_param(item), kind, item);
    }
    assert_eq!(p.counts().input_events_lost, Losses::refused(refused));
    assert_eq!(
        p.counts().input_params_lost,
        Losses::refused(refused_changes)
    );
    run(&mut processor);
    assert_eq!(
        notes(&mut controller),
        [(true, address(60), told_id(context.format, 1), 10)],
        "the block runs with what was taken"
    );
    let ids: Vec<u32> = param_changes(&mut controller).iter().map(|p| p.0).collect();
    assert!(
        !ids.is_empty() && ids.iter().all(|&id| id == spec::id::MODE),
        "{ids:?}"
    );
    end(controller, processor);
}

fn full_lists(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity = Capacity {
            events: count(2),
            param_changes: count(2),
            ..Capacity::default()
        };
    });
    push(&mut processor, 0, on(60, Some(1)));
    push(&mut processor, 1, on(61, Some(2)));
    let third = event(2, on(62, Some(3)));
    assert_refused(processor.push_event(third), PushErrorKind::Full, third);
    push_value(&mut processor, 0, spec::id::GAIN, 0.25);
    push_value(&mut processor, 0, spec::id::MODE, 1.0);
    let third = change(0, spec::id::TONE, 0.5);
    assert_refused(processor.push_param(third), PushErrorKind::Full, third);
    run(&mut processor);
    assert_eq!(notes(&mut controller).len(), 2);
    let ids: Vec<u32> = param_changes(&mut controller).iter().map(|p| p.0).collect();
    assert_eq!(ids, [spec::id::GAIN, spec::id::MODE]);
    assert_eq!(processor.counts().input_events_lost, Losses::refused(1));
    assert_eq!(processor.counts().input_params_lost, Losses::refused(1));
    // The next block has its room again.
    push(&mut processor, 0, on(62, Some(3)));
    run(&mut processor);
    assert_eq!(notes(&mut controller).len(), 3);
    end(controller, processor);
}

/// The unit gets the block's other events, and the next block counts its own alone.
fn a_message_the_unit_refuses(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::REFUSE_CABLE);
    let ports = plugin.ports().expect("ports");
    assert_eq!(ports.event_inputs.len(), 2);
    let (mut controller, mut processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    let refused = Event::NoteOn {
        port: 1,
        channel: 0,
        key: key(60),
        velocity: velocity(0.5),
        id: None,
    };
    push(&mut processor, 0, refused);
    push(&mut processor, 0, on(61, None));
    run(&mut processor);
    assert_eq!(processor.counts().input_events_lost, Losses::refused(1));
    assert_eq!(notes(&mut controller), [(true, 61, -1, 0)]);
    push(&mut processor, 0, on(62, None));
    run(&mut processor);
    assert_eq!(processor.counts().input_events_lost, Losses::refused(1));
    end(controller, processor);
}

fn past_the_frames(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    push(&mut processor, FRAMES, on(60, Some(1)));
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    let error = block(&mut processor, FRAMES, None, &inputs, &mut outputs)
        .expect_err("an event past the block");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert_eq!(processor.counts().input_events_lost, Losses::refused(1));
    run(&mut processor);
    assert_eq!(notes(&mut controller), []);
    push_value(&mut processor, FRAMES, spec::id::GAIN, 0.25);
    let error = block(&mut processor, FRAMES, None, &inputs, &mut outputs)
        .expect_err("a change past the block");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    end(controller, processor);
}

/// A change pushed at 37 holds from sample 37 on: `Gain` renders its -6 dB default before it and -9 dB from it.
fn a_change_is_a_step(context: &CaseContext<'_>) {
    let (controller, mut processor) = start(context, spec::script::LEVEL);
    push_value(&mut processor, 37, spec::id::GAIN, 0.25);
    let out = run(&mut processor);
    let expected: Vec<f32> = (0..FRAMES)
        .map(|i| if i < 37 { -6.0 } else { -9.0 })
        .collect();
    assert_eq!(out, expected);
    end(controller, processor);
}

/// The change a set value is in a block, of the changes [`changes_as_the_format_reads_them`] expects.
const SET: (u32, f64) = (0, 0.5);

/// CLAP's value event is a step, so each change is one event. VST 3 reads points as a line, so each change is the value
/// before it one sample earlier and then its own, unless a point is there already or it is at offset 0; two at one
/// offset are one point. `Gain` starts at 0.5 normalized.
fn changes_as_the_format_reads_them(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = spec::id::GAIN;
    let mut before = 0;
    let mut given = |controller: &mut Controller, clap: &[(u32, f64)], vst3: &[(u32, f64)]| {
        let all = param_changes(controller);
        let new: Vec<(u32, f64)> = all[before..].iter().map(|p| (p.2, p.1)).collect();
        before = all.len();
        let expected: Vec<(u32, f64)> = match context.format {
            Format::Clap => clap
                .iter()
                .map(|&(at, v)| (at, spec::sent(context.format, gain, v)))
                .collect(),
            Format::Vst3 => vst3.to_vec(),
            // Each change is a step, as CLAP's is; a value set at the call is no change of a block.
            Format::Au => clap
                .iter()
                .filter(|&&change| change != SET || !context.sets_at_the_call())
                .map(|&(at, v)| (at, spec::sent(context.format, gain, v)))
                .collect(),
        };
        assert_eq!(new, expected);
    };

    push_value(&mut processor, 10, gain, 0.25);
    run(&mut processor);
    given(&mut controller, &[(10, 0.25)], &[(9, 0.5), (10, 0.25)]);

    // The value kept is the last block's.
    push_value(&mut processor, 10, gain, 0.75);
    run(&mut processor);
    given(&mut controller, &[(10, 0.75)], &[(9, 0.25), (10, 0.75)]);

    push_value(&mut processor, 0, gain, 0.25);
    push_value(&mut processor, 1, gain, 1.0);
    push_value(&mut processor, 36, gain, 0.0);
    push_value(&mut processor, 37, gain, 0.25);
    run(&mut processor);
    given(
        &mut controller,
        &[(0, 0.25), (1, 1.0), (36, 0.0), (37, 0.25)],
        &[(0, 0.25), (1, 1.0), (35, 1.0), (36, 0.0), (37, 0.25)],
    );

    push_value(&mut processor, 1, gain, 0.75);
    push_value(&mut processor, 1, gain, 1.0);
    run(&mut processor);
    given(
        &mut controller,
        &[(1, 0.75), (1, 1.0)],
        &[(0, 0.25), (1, 1.0)],
    );

    // A set value goes at offset 0 and is what is kept before the next change.
    controller
        .set(ParamId::new(gain), n(0.5))
        .expect("a set value");
    controller.wait_for_the_controller();
    push_value(&mut processor, 20, gain, 0.0);
    run(&mut processor);
    given(
        &mut controller,
        &[(0, 0.5), (20, 0.0)],
        &[(0, 0.5), (19, 0.5), (20, 0.0)],
    );
    end(controller, processor);
}

/// As [`changes_and_values_share_room`], with a value set on the processor.
fn changes_and_a_processors_value(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.param_changes = count(2);
    });
    let (gain, mode, tone) = (spec::id::GAIN, spec::id::MODE, spec::id::TONE);
    let given = |controller: &mut Controller, processor: &mut Processor<f32>| -> Vec<u32> {
        run(processor);
        param_changes(controller).iter().map(|p| p.0).collect()
    };
    processor
        .set_value(change(0, mode, 1.0).value)
        .expect("a value");
    push_value(&mut processor, 0, gain, 0.25);
    push_value(&mut processor, 0, tone, 0.5);
    assert_eq!(given(&mut controller, &mut processor), [gain, tone]);
    assert!(processor.has_pending_values());
    assert_eq!(given(&mut controller, &mut processor), [gain, tone, mode]);
    assert!(!processor.has_pending_values());
    end(controller, processor);
}

/// With room for two parameter changes a block and two changes pushed, a set value waits for the next block. A change
/// pushed at offset 0 for the parameter a set value is of wins.
fn changes_and_values_share_room(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.param_changes = count(2);
    });
    let (gain, mode, tone) = (spec::id::GAIN, spec::id::MODE, spec::id::TONE);
    controller
        .set(ParamId::new(mode), n(1.0))
        .expect("a set value");
    push_value(&mut processor, 0, gain, 0.25);
    push_value(&mut processor, 0, tone, 0.5);
    run(&mut processor);
    let ids: Vec<u32> = param_changes(&mut controller).iter().map(|p| p.0).collect();
    assert_eq!(ids, [gain, tone]);
    assert_eq!(controller.pending().len(), 1, "the value waits");
    run(&mut processor);
    let ids: Vec<u32> = param_changes(&mut controller).iter().map(|p| p.0).collect();
    assert_eq!(ids, [gain, tone, mode]);
    assert_eq!(controller.pending().len(), 0);

    controller
        .set(ParamId::new(gain), n(0.75))
        .expect("a set value");
    push_value(&mut processor, 0, gain, 0.0);
    run(&mut processor);
    let last = *param_changes(&mut controller).last().expect("a change");
    assert_eq!(
        last,
        (gain, spec::sent(context.format, gain, 0.0), 0),
        "the pushed change is what the plugin has"
    );
    end(controller, processor);
}

/// Pushes, a reset and blocks with the note table and the lists full allocate and free nothing.
fn nothing_allocates(context: &CaseContext<'_>) {
    let (controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity = Capacity {
            events: count(8),
            param_changes: count(8),
            notes: count(4),
            ..Capacity::default()
        };
    });
    let inputs = main_signal::<f32>(2, FRAMES);
    let mut outputs = Audio::<f32>::unwritten(2, FRAMES);
    let ins = [Planes::new(inputs.data(), inputs.channels()).expect("planes")];
    let channels = outputs.channels();
    let mut outs = [PlanesMut::new(outputs.data_mut(), channels).expect("planes")];
    let mut out = Output::new(&Capacity::default());
    let p = &mut processor;
    let fill = |p: &mut Processor<f32>| {
        // Eight note-ons past a table of four, and one push more than either list takes.
        for key in 0..9 {
            let _ = p.push_event(event(usize::from(key), on(key, None)));
            let _ = p.push_param(change(usize::from(key), spec::id::GAIN, 0.25));
        }
    };
    on_audio_thread(|| {
        assert_no_alloc(|| {
            for round in 0..3 {
                fill(p);
                if round == 2 {
                    p.reset().expect("a reset");
                }
                let call = Process::<f32>::new(Samples::new(FRAMES))
                    .audio_in(&ins)
                    .audio_out(&mut outs);
                p.process(call, &mut out).expect("a block");
            }
        });
    });
    assert_eq!(processor.counts().notes_untracked, 4 + 8 + 4);
    assert_eq!(processor.counts().input_events_lost, Losses::refused(3));
    end(controller, processor);
}

/// A note the plugin ended (`CLAP_EVENT_NOTE_END`) is no longer in the table: a reset sends it no note-off, a note-off
/// with no id finds nothing, and the end is not counted as lost output.
fn a_note_end(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::END_NOTES);
    push(&mut processor, 3, on(60, None));
    let inputs = main_signal::<f32>(2, FRAMES);
    let mut outputs = Audio::<f32>::unwritten(2, FRAMES);
    let ins = [Planes::new(inputs.data(), inputs.channels()).expect("planes")];
    let channels = outputs.channels();
    let mut outs = [PlanesMut::new(outputs.data_mut(), channels).expect("planes")];
    let mut out = Output::new(&Capacity::default());
    on_audio_thread(|| {
        let call = Process::<f32>::new(Samples::new(FRAMES))
            .audio_in(&ins)
            .audio_out(&mut outs);
        assert_no_alloc(|| processor.process(call, &mut out)).expect("a block");
    });
    assert_eq!(out.losses(), Losses::ZERO);
    reset(&mut processor);
    push(&mut processor, 0, off(60, None));
    run(&mut processor);
    let ids: Vec<(bool, i32)> = notes(&mut controller).iter().map(|n| (n.0, n.2)).collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert_eq!(ids[1], (false, -1));
    end(controller, processor);
}

/// The test plugin declares `Mode` with a span that is no whole number of steps, so no value of it has a plain one.
fn a_parameter_with_no_range(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::MALFORMED_PARAM);
    let mode = change(0, spec::id::MODE, 0.5);
    assert_refused(
        processor.push_param(mode),
        PushErrorKind::InvalidRange,
        mode,
    );
    run(&mut processor);
    assert_eq!(param_changes(&mut controller), []);
    end(controller, processor);
}

/// A CLAP port that takes MIDI alone is given notes as MIDI messages, which have no id: velocity 0.5 is 64 of 127,
/// 0.25 is 32, and a note-on of velocity 0 is sent as 1, since 0 would be a note-off. A reset stops them as MIDI too.
/// It takes no note expression.
fn a_midi_only_port(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::MIDI_NOTES_ONLY);
    let note = |on, velocity: f64| {
        let (port, channel, key, id) = (0, 2, key(60), NoteId::new(1));
        let velocity = Velocity::new(velocity).expect("a velocity");
        if on {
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
        }
    };
    let expression = event(
        0,
        Event::NoteExpression {
            port: 0,
            channel: 0,
            key: key(60),
            id: None,
            expression: Expression::Brightness(n(0.5)),
        },
    );
    assert_refused(
        processor.push_event(expression),
        PushErrorKind::UnsupportedEvent,
        expression,
    );
    push(&mut processor, 0, note(true, 0.5));
    push(&mut processor, 1, note(false, 0.25));
    push(&mut processor, 2, note(true, 0.0));
    run(&mut processor);
    reset(&mut processor);
    run(&mut processor);
    assert_eq!(
        heard(&mut controller),
        [
            Seen::Midi(0, [0x92, 60, 64], 0),
            Seen::Midi(0, [0x82, 60, 32], 1),
            Seen::Midi(0, [0x92, 60, 1], 2),
            Seen::Midi(0, [0x82, 60, 0], 0),
        ]
    );
    assert_eq!(processor.counts().notes_as_midi, 4);
    end(controller, processor);
}

/// The test plugin writes `Gain` = 0.5 in a block that was given 0.25; the value kept before the next change is the
/// 0.5.
fn the_kept_value_follows_the_plugin(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::EMIT_OUTPUT);
    push_value(&mut processor, 0, spec::id::GAIN, 0.25);
    run(&mut processor);
    push_value(&mut processor, 10, spec::id::GAIN, 0.75);
    run(&mut processor);
    let given: Vec<(u32, f64)> = param_changes(&mut controller)[1..]
        .iter()
        .map(|p| (p.2, p.1))
        .collect();
    assert_eq!(given, [(9, 0.5), (10, 0.75)]);
    end(controller, processor);
}
