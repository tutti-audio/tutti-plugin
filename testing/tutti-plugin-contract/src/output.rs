//! The cases of what a plugin writes: `Output::{events, params, lost}`, checked against what the test plugin writes in
//! its `Emit` mode. The list is in the test plugin's `emit_events`: notes, a channel voice message and parameter
//! values, among items neither list carries.

use crate::events::{off, on};
use crate::hosting::Processor;
use tutti_events::Timed;
use tutti_midi1::U7;
use tutti_midi1::channel_voice::Message;
use tutti_midi1::control_change::ControllerNumber;
use tutti_plugin_host::Output;
use tutti_plugin_types::{
    Capacity, EditKind, Event, Expression, Notice, OutEvent, OutNoteId, ParamChange, ParamId,
};
use tutti_shared_plugin::transcript::note_address;
use tutti_units::{Amplitude, Losses, Normalized, Pan, Samples, Semitones, Velocity};

use crate::cases::{Case, CaseContext, configure_controller, trigger_controller};
use crate::events::{Seen, count, heard, key, start, start_with};
use crate::process::{Audio, end, main_signal, on_audio_thread, run_block};
use crate::{Format, spec};

const FRAMES: usize = 64;

/// What the test plugin writes of each format that neither list carries: CLAP a system message, a note-off of no one
/// key, a note expression on no one port, a value of no parameter and one out of range; VST 3 a note expression of a
/// type of the plugin's own and the value of no parameter. CLAP's gesture there is an edit, so it is not counted.
fn not_carried(format: Format) -> u64 {
    match format {
        Format::Clap => 5,
        Format::Vst3 => 2,
        // A timing clock is no event.
        Format::Au => 1,
    }
}

/// The cases of the output.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        (
            "the_events_a_plugin_writes_arrive_at_their_offsets",
            the_events_arrive,
        ),
        (
            "the_values_a_plugin_writes_arrive_in_offset_order",
            the_values_arrive,
        ),
        ("what_the_output_has_no_room_for_is_counted", a_full_output),
        ("a_block_replaces_the_last_blocks_output", each_block_anew),
        (
            "a_sysex_message_that_does_not_fit_is_dropped_whole",
            a_sysex_message_that_does_not_fit,
        ),
        ("a_block_says_whether_more_are_needed", a_status),
    ];
    if format == Format::Au {
        list.retain(|(name, _)| *name != "the_values_a_plugin_writes_arrive_in_offset_order");
    }
    if format != Format::Au {
        list.push(("a_plugin_that_echoes_plays_an_octave_up", notes_come_back));
    }
    // Only CLAP has a MIDI message for a note.
    if format == Format::Clap {
        list.push((
            "notes_sent_as_midi_reach_the_next_plugin",
            midi_notes_reach_the_next_plugin,
        ));
    }
    list
}

fn written(processor: &mut Processor<f32>, out: &mut Output) {
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    on_audio_thread(|| run_block(processor, out, &inputs, &mut outputs)).expect("a block");
}

fn note(on: bool, key_of: u8, velocity: f64, id: Option<i32>) -> OutEvent<'static> {
    let (port, channel, key) = (0, 1, key(key_of));
    let velocity = Velocity::new(velocity).expect("a velocity");
    let id = id.map(|id| OutNoteId::new(id).expect("an id"));
    if on {
        OutEvent::NoteOn {
            port,
            channel,
            key,
            velocity,
            id,
        }
    } else {
        OutEvent::NoteOff {
            port,
            channel,
            key,
            velocity,
            id,
        }
    }
}

fn at<T>(offset: usize, value: T) -> Timed<T> {
    Timed::new(Samples::new(offset), value)
}

fn value(offset: usize, id: u32, value: f64) -> Timed<ParamChange> {
    at(
        offset,
        ParamChange {
            id: ParamId::new(id),
            value: Normalized::new(value).expect("a value"),
        },
    )
}

/// `Gain` a quarter and then three quarters of its range, and `Tone` half of its.
fn values() -> [Timed<ParamChange>; 3] {
    [
        value(0, spec::id::GAIN, 0.25),
        value(0, spec::id::TONE, 0.5),
        value(1, spec::id::GAIN, 0.75),
    ]
}

/// The values the output has: none of an Audio Unit, which writes none.
fn written_values(format: Format) -> Vec<Timed<ParamChange>> {
    match format {
        Format::Clap | Format::Vst3 => values().to_vec(),
        Format::Au => Vec::new(),
    }
}

/// The SysEx message `n` of the three the test plugin writes, at its offset.
fn sysex(format: Format, n: usize) -> Timed<OutEvent<'static>> {
    let data = spec::OUT_SYSEX[n];
    let offset = spec::out_sysex_offsets(format)[n];
    at(offset, OutEvent::SysEx { port: 0, data })
}

/// Everything the test plugin writes that the output carries, in order.
fn written_events(format: Format) -> Vec<Timed<OutEvent<'static>>> {
    let midi = |channel, message| OutEvent::Midi {
        port: 0,
        channel,
        message,
    };
    let controller_change = midi(
        2,
        Message::ControlChange {
            controller: ControllerNumber::new(74).expect("a controller"),
            value: U7::new(100).expect("a data byte"),
        },
    );
    let expressions = spec::out_expressions(format).into_iter().map(|e| at(2, e));
    match format {
        Format::Clap => {
            let mut events = vec![
                at(0, note(true, 60, 0.5, None)),
                at(0, note(true, 61, 0.75, Some(7))),
                at(1, controller_change),
                sysex(format, 0),
                at(2, note(false, 61, 0.25, Some(7))),
            ];
            events.extend(expressions);
            events.extend([sysex(format, 1), sysex(format, 2)]);
            events
        }
        // As CLAP's, with the controller's value in its top 7 bits.
        Format::Au => {
            let mut events = vec![
                at(0, note(true, 60, 0.5, Some(0))),
                at(0, note(true, 61, 0.75, Some(1))),
                at(1, au_controller_change()),
                sysex(format, 0),
                at(2, note(false, 61, 0.25, Some(1))),
            ];
            events.extend(expressions);
            events.extend([sysex(format, 1), sysex(format, 2)]);
            events
        }
        // The key pressure is half of its range, which is 63.5 of MIDI's 127.
        Format::Vst3 => {
            let pressure = Message::PolyphonicKeyPressure {
                note: key(60),
                pressure: U7::new(64).expect("a data byte"),
            };
            let mut events = vec![
                at(0, note(true, 60, 0.5, None)),
                at(0, note(true, 61, 0.75, Some(-1000))),
                at(1, controller_change),
                at(2, note(false, 61, 0.25, Some(-1000))),
                at(2, midi(1, pressure)),
            ];
            events.extend(expressions);
            events.extend((0..3).map(|n| sysex(format, n)));
            events
        }
    }
}

/// The controller change an Audio Unit writes: controller 74 at half its range on channel 2.
fn au_controller_change() -> OutEvent<'static> {
    OutEvent::Midi {
        port: 0,
        channel: 2,
        message: Message::ControlChange {
            controller: ControllerNumber::new(74).expect("a controller"),
            value: U7::new(64).expect("a data byte"),
        },
    }
}

/// The events of `out`. An Audio Unit's notes have the ids the host gives them, which are named here in the order they
/// first appear, and its values are the 32 bits of a packet, which are rounded to what they stand for.
fn events_of<'a>(format: Format, out: &'a Output) -> Vec<Timed<OutEvent<'a>>> {
    let mut events: Vec<_> = out.events().collect();
    if format != Format::Au {
        return events;
    }
    let mut ids: Vec<OutNoteId> = Vec::new();
    let mut named = |id: &mut Option<OutNoteId>| {
        if let Some(given) = id {
            let index = ids.iter().position(|i| i == given).unwrap_or_else(|| {
                ids.push(*given);
                ids.len() - 1
            });
            *given = OutNoteId::new(index as i32).expect("an id");
        }
    };
    let round = |x: f64| (x * 1e6).round() / 1e6;
    let normalized = |x: Normalized| Normalized::new(round(x.get())).expect("a value");
    for event in &mut events {
        match &mut event.value {
            OutEvent::NoteOn { velocity, id, .. } | OutEvent::NoteOff { velocity, id, .. } => {
                *velocity =
                    Velocity::new((velocity.get() * 1e4).round() / 1e4).expect("a velocity");
                named(id);
            }
            OutEvent::NoteExpression { expression, id, .. } => {
                named(id);
                *expression = match *expression {
                    Expression::Volume(v) => {
                        Expression::Volume(Amplitude::new(round(v.get())).expect("an amplitude"))
                    }
                    Expression::Pan(v) => Expression::Pan(Pan::new(round(v.get())).expect("a pan")),
                    Expression::Tuning(v) => Expression::Tuning(Semitones::new(round(v.get()))),
                    Expression::Expression(v) => Expression::Expression(normalized(v)),
                    Expression::Brightness(v) => Expression::Brightness(normalized(v)),
                    Expression::Pressure(v) => Expression::Pressure(normalized(v)),
                    other => other,
                };
            }
            _ => {}
        }
    }
    events
}

/// Notes with the ids the plugin gave them, its own range's included, channel voice messages, note expressions and
/// SysEx messages, by offset.
fn the_events_arrive(context: &CaseContext<'_>) {
    let (controller, mut processor) = start(context, spec::script::EMIT);
    let mut out = Output::new(&Capacity::default());
    written(&mut processor, &mut out);
    assert_eq!(
        events_of(context.format, &out),
        written_events(context.format),
        "the events the plugin wrote"
    );
    end(controller, processor);
}

/// The room of the SysEx test: the first message and the last fit in it, and the one between does not.
const SYSEX_ROOM: u32 = 10;

/// A SysEx message that does not fit whole is dropped, never cut, and counted: in `output_lost` when the activation's
/// room is what it does not fit, and in the output's count when the output's is.
fn a_sysex_message_that_does_not_fit(context: &CaseContext<'_>) {
    let fitted: Vec<_> = written_events(context.format)
        .into_iter()
        .filter(|e| e.value != sysex(context.format, 1).value)
        .collect();

    let (controller, mut processor) = start_with(context, spec::script::EMIT, |setup| {
        setup.capacity.out_sysex_bytes = count(SYSEX_ROOM);
    });
    let mut out = Output::new(&Capacity::default());
    written(&mut processor, &mut out);
    assert_eq!(events_of(context.format, &out), fitted);
    assert_eq!(out.losses(), Losses::refused(not_carried(context.format)));
    assert_eq!(processor.counts().output_lost, Losses::refused(1));
    end(controller, processor);

    let (controller, mut processor) = start(context, spec::script::EMIT);
    let mut out = Output::new(&Capacity {
        out_sysex_bytes: count(SYSEX_ROOM),
        ..Capacity::default()
    });
    written(&mut processor, &mut out);
    assert_eq!(events_of(context.format, &out), fitted);
    assert_eq!(
        out.losses(),
        Losses::refused(not_carried(context.format)) + Losses::lost(1)
    );
    assert_eq!(processor.counts().output_lost, Losses::ZERO);
    end(controller, processor);
}

/// Every parameter change, with its offset, in offset order: the two parameters of a format that writes a queue for
/// each are merged.
fn the_values_arrive(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::EMIT);
    let mut out = Output::new(&Capacity::default());
    written(&mut processor, &mut out);
    assert_eq!(out.params(), written_values(context.format));
    assert_eq!(out.losses(), Losses::refused(not_carried(context.format)));
    assert_eq!(processor.counts().output_lost, Losses::ZERO);
    let gesture: Vec<Notice> = match context.format {
        Format::Clap => [EditKind::Begin, EditKind::End]
            .map(|kind| Notice::Edit {
                id: ParamId::new(spec::id::GAIN),
                kind,
            })
            .to_vec(),
        Format::Vst3 | Format::Au => Vec::new(),
    };
    assert_eq!(controller.take_notices(), gesture);
    end(controller, processor);
}

/// With room for two events and one value, the output keeps the first of each and counts the rest.
fn a_full_output(context: &CaseContext<'_>) {
    let (controller, mut processor) = start(context, spec::script::EMIT);
    let mut out = Output::new(&Capacity {
        out_events: count(2),
        out_param_changes: count(1),
        ..Capacity::default()
    });
    written(&mut processor, &mut out);
    // Of the events, two are kept; of the three values, one.
    let values_lost = written_values(context.format).len().saturating_sub(1) as u64;
    let more = written_events(context.format).len() as u64 - 2 + values_lost;
    assert_eq!(out.events().len(), 2);
    let values = written_values(context.format);
    assert_eq!(out.params(), &values[..values.len().min(1)]);
    assert_eq!(
        out.losses(),
        Losses::refused(not_carried(context.format)) + Losses::lost(more)
    );
    end(controller, processor);
}

/// What the output has of a second block. An Audio Unit's notes are told by their keys, whose per-note controllers
/// stay with the key (M2-104): the note at key 60 begins with what the first block left there, its pitch and its
/// pressure before its controllers, and the first block's note, which still sounds, is moved by each later controller
/// of the key as the new one is, the older first.
fn written_again(format: Format) -> Vec<Timed<OutEvent<'static>>> {
    let events = written_events(format);
    if format != Format::Au {
        return events;
    }
    // Ids are named in the order they appear: this block's two notes, then the older one.
    let of = |event: &Timed<OutEvent<'static>>, offset, note| {
        let mut copy = *event;
        copy.offset = offset;
        if let OutEvent::NoteExpression { id, .. } = &mut copy.value {
            *id = OutNoteId::new(note);
        }
        copy
    };
    let is_expression =
        |e: &&Timed<OutEvent<'static>>| matches!(e.value, OutEvent::NoteExpression { .. });
    let mut left: Vec<_> = events
        .iter()
        .filter(is_expression)
        .map(|event| of(event, events[0].offset, 0))
        .collect();
    left.sort_by_key(|event| match event.value {
        OutEvent::NoteExpression {
            expression: Expression::Tuning(_),
            ..
        } => 0,
        OutEvent::NoteExpression {
            expression: Expression::Pressure(_),
            ..
        } => 1,
        _ => 2,
    });
    let mut again: Vec<_> = events
        .iter()
        .flat_map(|event| {
            let older = is_expression(&event).then(|| of(event, event.offset, 2));
            older.into_iter().chain([*event])
        })
        .collect();
    again.splice(1..1, left);
    again
}

/// Each block's lists are its own; the count is cumulative; a block that does not run leaves them empty.
fn each_block_anew(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::EMIT);
    let mut out = Output::new(&Capacity::default());
    written(&mut processor, &mut out);
    written(&mut processor, &mut out);
    assert_eq!(
        events_of(context.format, &out),
        written_again(context.format)
    );
    assert_eq!(out.params(), written_values(context.format));
    assert_eq!(
        out.losses(),
        Losses::refused(2 * not_carried(context.format))
    );

    written(&mut processor, &mut out);
    configure_controller(&mut controller, spec::script::REFUSE_PROCESS);
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    on_audio_thread(|| run_block(&mut processor, &mut out, &inputs, &mut outputs))
        .expect_err("a failing block");
    assert!(out.events().len() == 0 && out.params().is_empty());

    configure_controller(&mut controller, 0);
    written(&mut processor, &mut out);
    assert!(out.events().len() == 0 && out.params().is_empty());
    end(controller, processor);
}

/// What the plugin answers to a block is what the block returns: CLAP's four answers, and `Continue` for VST 3, which
/// has none.
fn a_status(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let mut out = Output::new(&Capacity::default());
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    for (told, status) in spec::statuses(context.format) {
        trigger_controller(&mut controller, 0, told, None);
        let answered =
            on_audio_thread(|| run_block(&mut processor, &mut out, &inputs, &mut outputs));
        assert_eq!(answered.expect("a block"), status, "trigger {told}");
    }
    end(controller, processor);
}

/// The test plugin's own notes: each note on and off it is given comes out an octave up, on its
/// frame.
fn notes_come_back(context: &CaseContext<'_>) {
    let (controller, mut processor) = start(context, spec::script::ECHO);
    let mut out = Output::new(&Capacity::default());
    for (offset, event) in [(3, on(60, None)), (9, off(60, None))] {
        processor
            .push_event(Timed::new(Samples::new(offset), event))
            .unwrap_or_else(|e| panic!("push {event:?}: {e}"));
    }
    written(&mut processor, &mut out);
    let notes: Vec<_> = out
        .events()
        .map(|event| match event.value {
            OutEvent::NoteOn { key, .. } => (event.offset.get(), true, key),
            OutEvent::NoteOff { key, .. } => (event.offset.get(), false, key),
            other => panic!("not a note: {other:?}"),
        })
        .collect();
    assert_eq!(notes, [(3, true, key(72)), (9, false, key(72))]);
    end(controller, processor);
}

/// One plugin sends its notes as MIDI messages, which come out as notes; pushed to a second one, they are heard as such, the Note On of velocity 0 as the end of its note.
fn midi_notes_reach_the_next_plugin(context: &CaseContext<'_>) {
    let (sender_controller, mut sender) = start(context, spec::script::MIDI_NOTES);
    let mut sent = Output::new(&Capacity::default());
    written(&mut sender, &mut sent);

    let (mut controller, mut receiver) = start(context, 0);
    for event in sent.events() {
        assert!(
            matches!(
                event.value,
                OutEvent::NoteOn { .. } | OutEvent::NoteOff { .. }
            ),
            "{event:?}"
        );
        let next = Event::try_from(event.value).expect("an event");
        receiver
            .push_event(Timed::new(event.offset, next))
            .unwrap_or_else(|e| panic!("push {next:?}: {e}"));
    }
    written(&mut receiver, &mut Output::new(&Capacity::default()));

    let notes: Vec<_> = heard(&mut controller)
        .into_iter()
        .map(|seen| match seen {
            Seen::Note(on, address, id, at, velocity) => (on, address, id, at, velocity),
            other => panic!("not a note: {other:?}"),
        })
        .collect();
    let [(.., first, _, _), (.., second, _, _), ..] = notes[..] else {
        panic!("two notes start: {notes:?}");
    };
    assert_ne!(first, second, "each note has an id of its own");
    let (low, high) = (note_address(0, 1, 60), note_address(0, 1, 61));
    assert_eq!(
        notes,
        [
            (true, low, first, 0, 100.0 / 127.0),
            (true, high, second, 1, 1.0 / 127.0),
            (false, low, first, 2, 0.5),
            (false, high, second, 3, 32.0 / 127.0),
        ]
    );
    end(sender_controller, sender);
    end(controller, receiver);
}
