//! The cases of note expressions, MIDI and SysEx into the plugin, checked against what the test plugin records it was
//! given. The expression figures are the formats' own: CLAP takes the units (`events.h`; its pan runs `0..=1`), VST 3
//! takes `0..=1` (`ivstnoteexpression.h`: volume is amplitude / 4, so `0.25` is 0 dB; pan `0.5` is the centre; tuning
//! is semitones / 240 + 0.5).

use crate::hosting::{Controller, Processor};
use assert_no_alloc::assert_no_alloc;
use tutti_buffers::{Planes, PlanesMut};
use tutti_midi1::channel_voice::Message;
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{U7, U14};
use tutti_plugin_host::{Output, Process};
use tutti_plugin_types::PushErrorKind;
use tutti_plugin_types::{Capacity, Event, Expression, Layout, NoteId};
use tutti_shared_plugin::transcript::note_address;
use tutti_units::{Amplitude, Losses, Pan, Samples, Semitones};

use crate::cases::{Case, CaseContext, load_single_component};
use crate::events::{
    Seen, address, assert_refused, count, event, heard, key, n, off, on, push, push_value, reset,
    run, start, start_with,
};
use crate::process::{Audio, end, main_signal, on_audio_thread, setup};
use crate::{Format, spec};

const FRAMES: usize = 64;

/// The cases of expressions, MIDI and SysEx.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        (
            "each_expression_arrives_in_the_formats_figures",
            each_expression,
        ),
        ("a_volume_of_zero_silences_a_note", a_volume_of_zero),
        (
            "an_expression_without_an_id_takes_the_oldest_note",
            an_expression_finds_its_note,
        ),
        (
            "at_one_offset_an_expression_follows_its_note_on",
            the_order_at_one_offset,
        ),
        ("midi_messages_arrive", midi_arrives),
        ("sysex_arrives_byte_for_byte", sysex_arrives),
        (
            "a_block_holds_sixty_four_kibibytes_of_sysex",
            sysex_capacity,
        ),
        (
            "events_in_and_out_allocate_nothing",
            events_in_and_out_allocate_nothing,
        ),
    ];
    if format == Format::Vst3 {
        list.push((
            "a_plugin_without_note_expressions_refuses_all_but_pressure",
            no_expressions,
        ));
    }
    if format == Format::Au {
        // Packets carry no note id, so none is found, and they carry only a whole message.
        list.retain(|(name, _)| {
            !matches!(
                *name,
                "an_expression_without_an_id_takes_the_oldest_note"
                    | "a_block_holds_sixty_four_kibibytes_of_sysex"
            )
        });
        list.push((
            "a_block_holds_sixty_four_kibibytes_of_whole_sysex",
            whole_sysex_capacity,
        ));
    }
    list
}

fn expression(raw: u8, id: Option<i32>, expression: Expression) -> Event<'static> {
    Event::NoteExpression {
        port: 0,
        channel: 0,
        key: key(raw),
        id: id.map(|id| NoteId::new(id).expect("an id")),
        expression,
    }
}

/// Everything the test plugin was given but the values and the notes: `(what, offset)`.
fn others(controller: &mut Controller) -> Vec<Seen> {
    heard(controller)
        .into_iter()
        .filter(|seen| !matches!(seen, Seen::Note(..) | Seen::Param(..)))
        .collect()
}

/// The record of an expression the test plugin is given for key 60 and note `id` at `at`: VST 3 names no channel or key
/// in a note expression.
fn given(context: &CaseContext<'_>, expression: u32, value: f64, id: i32, at: u32) -> Seen {
    let address = match context.format {
        Format::Clap => address(60),
        Format::Vst3 => note_address(0, 0, 0),
        Format::Au => unreachable!("an Audio Unit is given packets"),
    };
    Seen::Expression(expression, value, address, id, at)
}

/// Every expression, at both ends where it has a range: CLAP is given the units, VST 3 the normalized value. Pressure
/// is VST 3's poly pressure event, not a note expression.
fn each_expression(context: &CaseContext<'_>) {
    let amplitude = |a| Expression::Volume(Amplitude::new(a).expect("an amplitude"));
    let pan = |p| Expression::Pan(Pan::new(p).expect("a pan"));
    let tuning = |s| Expression::Tuning(Semitones::new(s));
    // The expression, CLAP's id and value, VST 3's value. The ids are one and the same in the two headers.
    let table: [(Expression, u32, f64, f64); 14] = [
        (amplitude(1.0), 0, 1.0, 0.25),
        (amplitude(4.0), 0, 4.0, 1.0),
        (amplitude(0.5), 0, 0.5, 0.125),
        (pan(-1.0), 1, 0.0, 0.0),
        (pan(0.5), 1, 0.75, 0.75),
        (pan(1.0), 1, 1.0, 1.0),
        (tuning(12.0), 2, 12.0, 132.0 / 240.0),
        (tuning(-120.0), 2, -120.0, 0.0),
        (tuning(120.0), 2, 120.0, 1.0),
        (Expression::Vibrato(n(0.3)), 3, 0.3, 0.3),
        (Expression::Expression(n(0.0)), 4, 0.0, 0.0),
        (Expression::Expression(n(1.0)), 4, 1.0, 1.0),
        (Expression::Brightness(n(0.8)), 5, 0.8, 0.8),
        (Expression::Pressure(n(0.25)), 6, 0.25, 0.25),
    ];
    let (mut controller, mut processor) = start(context, 0);
    if context.format == Format::Au {
        au_expressions(&mut controller, &mut processor, &table.map(|row| row.0));
        end(controller, processor);
        return;
    }
    push(&mut processor, 0, on(60, Some(1)));
    for (at, &(value, ..)) in (1..).zip(&table) {
        push(&mut processor, at, expression(60, Some(1), value));
    }
    run(&mut processor);
    let expected: Vec<Seen> = (1..)
        .zip(table)
        .map(|(at, (value, id, clap, vst3))| match context.format {
            Format::Clap => given(context, id, clap, 1, at),
            Format::Au => unreachable!("checked above"),
            Format::Vst3 => {
                if matches!(value, Expression::Pressure(_)) {
                    Seen::Pressure(address(60), vst3, 1, at)
                } else {
                    given(context, id, vst3, 1, at)
                }
            }
        })
        .collect();
    assert_eq!(others(&mut controller), expected);
    assert_eq!(processor.counts().input_events_lost, Losses::ZERO);
    end(controller, processor);
}

/// The single-component instrument has no `INoteExpressionController`, so it is sent no note expression, and the push
/// says so. Pressure is an event of its own.
fn no_expressions(context: &CaseContext<'_>) {
    let mut plugin = load_single_component(context);
    let layout = Layout::default_for(&plugin.ports().expect("ports"));
    let (controller, mut processor) = plugin
        .activate::<f32>(setup(layout))
        .unwrap_or_else(|e| panic!("the instrument does not activate: {e:?}"));
    let port = processor.accepts().event_inputs[0];
    assert!(!port.expressions && port.pressure);
    push(&mut processor, 0, on(60, Some(1)));
    let tuning = event(
        1,
        expression(60, Some(1), Expression::Tuning(Semitones::new(1.0))),
    );
    assert_refused(
        processor.push_event(tuning),
        PushErrorKind::UnsupportedEvent,
        tuning,
    );
    push(
        &mut processor,
        1,
        expression(60, Some(1), Expression::Pressure(n(0.5))),
    );
    end(controller, processor);
}

/// The first word of an Audio Unit's per-note packet for key 60 on channel 0: MIDI 2.0 channel voice (type 4), then
/// the status, the note and the controller's index (M2-104 7.4).
const fn per_note(status: u32, index: u32) -> u32 {
    0x4000_3C00 | status << 20 | index
}

/// Each expression as the MIDI 2.0 message `tutti-plugin-ump` documents for it: Registered Per-Note Controller 7 the
/// square root of a volume, 10 a pan, 3 a pitch in 7.25 fixed point, 77 vibrato, 11 expression, 74 brightness, and
/// poly pressure. A volume above 1 and a pitch outside 0 to 128 have no message, and are counted.
fn au_expressions(
    controller: &mut Controller,
    processor: &mut Processor<f32>,
    values: &[Expression],
) {
    // `(word, the value as a fraction of the range)`, or nothing for one no message carries.
    let sent: [Option<(u32, f64)>; 14] = [
        Some((per_note(0, 7), 1.0)),
        None,
        Some((per_note(0, 7), 0.5_f64.sqrt())),
        Some((per_note(0, 10), 0.0)),
        Some((per_note(0, 10), 0.75)),
        Some((per_note(0, 10), 1.0)),
        Some((
            per_note(0, 3),
            f64::from(72_u32 << 25) / f64::from(u32::MAX),
        )),
        None,
        None,
        Some((per_note(0, 77), 0.3)),
        Some((per_note(0, 11), 0.0)),
        Some((per_note(0, 11), 1.0)),
        Some((per_note(0, 74), 0.8)),
        Some((per_note(0xA, 0), 0.25)),
    ];
    push(processor, 0, on(60, Some(1)));
    for (at, &value) in (1..).zip(values) {
        push(processor, at, expression(60, Some(1), value));
    }
    run(processor);
    let given = others(controller);
    let expected: Vec<(u32, u32, f64)> = (1..)
        .zip(sent)
        .filter_map(|(at, sent)| sent.map(|(word, value)| (at, word, value)))
        .collect();
    assert_eq!(given.len(), expected.len(), "{given:?}");
    for (seen, (at, word, value)) in given.iter().zip(expected) {
        let Seen::Ump(first, second, offset) = *seen else {
            panic!("not a packet: {seen:?}");
        };
        assert_eq!((first, offset), (word, at), "{given:?}");
        let fraction = f64::from(second) / f64::from(u32::MAX);
        assert!((fraction - value).abs() < 1e-6, "{seen:?} is not {value}");
    }
    assert_eq!(processor.counts().input_events_lost, Losses::refused(3));
}

/// A volume of zero is taken and reaches the plugin as silence: VST 3's 0 (`ivstnoteexpression.h`), and for CLAP,
/// whose range is `0 < x <= 4` (`events.h`), the smallest positive normal value.
fn a_volume_of_zero(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    push(&mut processor, 0, on(60, Some(1)));
    let silence = Expression::Volume(Amplitude::new(0.0).expect("an amplitude"));
    push(&mut processor, 1, expression(60, Some(1), silence));
    run(&mut processor);
    let told = match context.format {
        Format::Clap => given(context, 0, f64::MIN_POSITIVE, 1, 1),
        Format::Vst3 => given(context, 0, 0.0, 1, 1),
        Format::Au => Seen::Ump(per_note(0, 7), 0, 1),
    };
    assert_eq!(others(&mut controller), [told]);
    assert_eq!(processor.counts().input_events_lost, Losses::ZERO);
    end(controller, processor);
}

/// Two notes sound on one key: an expression with no id is the older's, one with an id that note's, and one for a key
/// with no note goes with none. A note that a block stops is not the one a later expression there finds.
fn an_expression_finds_its_note(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let bright = |id| expression(60, id, Expression::Brightness(n(0.5)));
    push(&mut processor, 0, on(60, Some(1)));
    push(&mut processor, 0, on(60, Some(2)));
    push(&mut processor, 1, bright(None));
    push(&mut processor, 2, bright(Some(2)));
    push(&mut processor, 3, off(60, Some(1)));
    push(&mut processor, 3, bright(None));
    push(&mut processor, 4, off(60, Some(2)));
    push(&mut processor, 5, bright(None));
    run(&mut processor);
    let ids: Vec<i32> = others(&mut controller)
        .into_iter()
        .filter_map(|seen| match seen {
            Seen::Expression(_, _, _, id, _) => Some(id),
            _ => None,
        })
        .collect();
    assert_eq!(ids, [1, 2, 2, -1]);
    end(controller, processor);
}

/// At one offset a block's events reach the plugin in the order pushed, but for the note-off of a note that sounds
/// already, which goes ahead of the note-on of its key, and the messages for no one note, which go ahead of the note-ons
/// pushed before them. An expression pushed before its note-on follows it.
fn the_order_at_one_offset(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    push(&mut processor, 0, on(60, Some(1)));
    run(&mut processor);
    let before = heard(&mut controller).len();
    let pressure = Event::Midi {
        port: 0,
        channel: 0,
        message: Message::PolyphonicKeyPressure {
            note: key(62),
            pressure: U7::new(127).expect("a data byte"),
        },
    };
    let brightness = Expression::Brightness(n(0.5));
    push(&mut processor, 37, on(60, Some(3)));
    push(&mut processor, 37, off(60, Some(1)));
    push(&mut processor, 37, expression(62, None, brightness));
    push(&mut processor, 37, on(62, Some(2)));
    if matches!(context.format, Format::Clap | Format::Au) {
        let message = Message::ControlChange {
            controller: ControllerNumber::new(1).expect("a controller"),
            value: U7::new(2).expect("a data byte"),
        };
        push(
            &mut processor,
            37,
            Event::Midi {
                port: 0,
                channel: 0,
                message,
            },
        );
    }
    push(
        &mut processor,
        37,
        Event::SysEx {
            port: 0,
            data: &[0xf0, 0xf7],
        },
    );
    push(&mut processor, 37, pressure);
    push(&mut processor, 37, off(62, None));
    push_value(&mut processor, 37, spec::id::GAIN, 0.25);
    run(&mut processor);
    let sysex = Seen::SysEx(0, 2, vec![0xf0, 0xf7], 37);
    let old_off = Seen::Note(false, address(60), 1, 37, 0.25);
    let again = Seen::Note(true, address(60), 3, 37, 0.5);
    let note_on = Seen::Note(true, address(62), 2, 37, 0.5);
    let new_off = Seen::Note(false, address(62), 2, 37, 0.25);
    let all = heard(&mut controller).split_off(before);
    match context.format {
        Format::Clap => {
            let gain = spec::sent(context.format, spec::id::GAIN, 0.25);
            assert_eq!(
                all,
                [
                    Seen::Param(spec::id::GAIN, gain, 37),
                    old_off,
                    Seen::Midi(0, [0xb0, 1, 2], 37),
                    sysex,
                    again,
                    note_on,
                    Seen::Expression(5, 0.5, address(62), 2, 37),
                    Seen::Midi(0, [0xa0, 62, 127], 37),
                    new_off,
                ]
            );
        }
        // The same order, as packets: poly pressure and the controller in MIDI 2.0.
        Format::Au => {
            let all: Vec<Seen> = all
                .into_iter()
                .filter(|s| !matches!(s, Seen::Param(..)))
                .collect();
            assert_eq!(
                all,
                [
                    Seen::Note(false, address(60), -1, 37, 0.25),
                    Seen::Ump(0x40B0_0100, 2 << 25, 37),
                    sysex,
                    Seen::Note(true, address(60), -1, 37, 0.5),
                    Seen::Note(true, address(62), -1, 37, 0.5),
                    Seen::Ump(0x4000_3E4A, 0x8000_0000, 37),
                    Seen::Ump(0x40A0_3E00, u32::MAX, 37),
                    Seen::Note(false, address(62), -1, 37, 0.25),
                ]
            );
        }
        Format::Vst3 => {
            let all: Vec<Seen> = all
                .into_iter()
                .filter(|s| !matches!(s, Seen::Param(..)))
                .collect();
            assert_eq!(
                all,
                [
                    old_off,
                    sysex,
                    again,
                    note_on,
                    Seen::Expression(5, 0.5, note_address(0, 0, 0), 2, 37),
                    Seen::Pressure(address(62), 1.0, -1, 37),
                    new_off,
                ]
            );
        }
    }
    end(controller, processor);
}

/// A CLAP port that takes MIDI is given each channel voice message as its bytes; VST 3 has an event for polyphonic key
/// pressure alone, whose 7 bits are `v / 127`.
fn midi_arrives(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let seven = |v| U7::new(v).expect("a data byte");
    let midi = |channel, message| Event::Midi {
        port: 0,
        channel,
        message,
    };
    let pressure = |note, value| Message::PolyphonicKeyPressure {
        note: key(note),
        pressure: seven(value),
    };
    let expected = match context.format {
        Format::Au => {
            au_midi_arrives(&mut controller, &mut processor);
            end(controller, processor);
            return;
        }
        Format::Clap => {
            let messages = [
                midi(
                    3,
                    Message::ControlChange {
                        controller: ControllerNumber::new(74).expect("a controller"),
                        value: seven(100),
                    },
                ),
                midi(0, Message::PitchBend(U14::new(8192).expect("a bend"))),
                midi(1, Message::ChannelPressure(seven(5))),
                midi(2, Message::ProgramChange(seven(9))),
                midi(0, pressure(60, 127)),
            ];
            for (at, message) in (0..).zip(messages) {
                push(&mut processor, at, message);
            }
            vec![
                Seen::Midi(0, [0xb3, 74, 100], 0),
                Seen::Midi(0, [0xe0, 0, 64], 1),
                Seen::Midi(0, [0xd1, 5, 0], 2),
                Seen::Midi(0, [0xc2, 9, 0], 3),
                Seen::Midi(0, [0xa0, 60, 127], 4),
            ]
        }
        Format::Vst3 => {
            push(&mut processor, 0, midi(3, pressure(60, 127)));
            push(&mut processor, 1, midi(0, pressure(61, 0)));
            vec![
                Seen::Pressure(note_address(0, 3, 60), 1.0, -1, 0),
                Seen::Pressure(note_address(0, 0, 61), 0.0, -1, 1),
            ]
        }
    };
    run(&mut processor);
    assert_eq!(heard(&mut controller), expected);
    end(controller, processor);
}

/// An Audio Unit is given each channel voice message as its MIDI 2.0 translation (M2-104 D.3), whose values are scaled
/// up and keep their 7 or 14 bits at the top. A bank select has no message of its own there: the Program Change that
/// follows one carries the bank, with its Bank Valid bit set.
fn au_midi_arrives(controller: &mut Controller, processor: &mut Processor<f32>) {
    let seven = |v| U7::new(v).expect("a data byte");
    let control = |number, value| Message::ControlChange {
        controller: ControllerNumber::new(number).expect("a controller"),
        value: seven(value),
    };
    let messages = [
        (3, control(74, 100)),
        (0, Message::PitchBend(U14::new(8192).expect("a bend"))),
        (1, Message::ChannelPressure(seven(5))),
        (2, Message::ProgramChange(seven(9))),
        (
            0,
            Message::PolyphonicKeyPressure {
                note: key(60),
                pressure: seven(127),
            },
        ),
        (0, control(0, 5)),
        (0, control(32, 6)),
        (0, Message::ProgramChange(seven(9))),
    ];
    for (at, (channel, message)) in (0..).zip(messages) {
        let event = Event::Midi {
            port: 0,
            channel,
            message,
        };
        push(processor, at, event);
    }
    run(processor);
    // `(the first word, the bits of the second that hold the value, the value)`.
    let expected = [
        (0x40B3_4A00, 25, 100),
        (0x40E0_0000, 18, 8192),
        (0x40D1_0000, 25, 5),
        (0x40C2_0000, 24, 9),
        (0x40A0_3C00, 25, 127),
    ];
    let all = heard(controller);
    // The two controllers of the bank are no messages of the unit's own.
    assert_eq!(all.len(), expected.len() + 1, "{all:?}");
    for (at, (seen, (word, shift, value))) in (0..).zip(all.iter().zip(expected)) {
        let Seen::Ump(first, second, offset) = *seen else {
            panic!("not a packet: {seen:?}");
        };
        assert_eq!(
            (first, second >> shift, offset),
            (word, value, at),
            "{all:?}"
        );
    }
    assert_eq!(all[5], Seen::Ump(0x40C0_0001, 0x0900_0506, 7), "{all:?}");
    assert_eq!(processor.counts().input_events_lost, Losses::ZERO);
}

/// Each message's bytes arrive as they were when pushed, whatever they are, at their offsets and in push order; the
/// next block has none of them.
fn sysex_arrives(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let messages: [(usize, Vec<u8>); 4] = [
        (3, vec![0xf0, 0x7e, 0x7f, 0x09, 0x01, 0xf7]),
        (3, vec![0xf0, 1, 2, 3, 4, 5, 6, 7, 0xf7]),
        (9, vec![1, 2, 3]),
        (9, Vec::new()),
    ];
    let mut expected = Vec::new();
    for (at, message) in &messages {
        // The bytes are copied at the push: they are gone before the block runs.
        let mut bytes = message.clone();
        push(
            &mut processor,
            *at,
            Event::SysEx {
                port: 0,
                data: &bytes,
            },
        );
        bytes.fill(0xff);
        let at = u32::try_from(*at).expect("an offset");
        let length = u32::try_from(message.len()).expect("a length");
        expected.push(Seen::SysEx(0, length, message.clone(), at));
    }
    run(&mut processor);
    // A packet carries a whole message between its F0 and F7, which these two have; the others are counted.
    if context.format == Format::Au {
        expected.truncate(2);
        assert_eq!(processor.counts().input_events_lost, Losses::refused(2));
    }
    assert_eq!(heard(&mut controller), expected);
    run(&mut processor);
    assert_eq!(heard(&mut controller).len(), expected.len(), "sent once");
    end(controller, processor);
}

/// As [`sysex_capacity`], with one whole message, which is all that packets carry.
fn whole_sysex_capacity(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let mut all = vec![0x55; 64 * 1024];
    all[0] = 0xF0;
    *all.last_mut().expect("a byte") = 0xF7;
    let sysex = |data| event(0, Event::SysEx { port: 0, data });
    let short = [0xF0, 0xF7];
    processor.push_event(sysex(&all)).expect("a full block's");
    assert_refused(
        processor.push_event(sysex(&short)),
        PushErrorKind::Full,
        sysex(&short),
    );
    let refused = processor.counts().input_events_lost;
    run(&mut processor);
    let heard = heard(&mut controller);
    let [Seen::SysEx(0, 65536, ..)] = heard[..] else {
        panic!("not the message whole: {heard:?}");
    };
    let dropped = processor.counts().input_events_lost;
    assert_eq!(dropped, refused, "the block dropped none");
    end(controller, processor);
}

/// The SysEx bytes of one block are at most 64 KiB: a message past that is refused `Full`, and the next block has its
/// room again.
fn sysex_capacity(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let all = vec![0x55; 64 * 1024];
    let sysex = |data| event(0, Event::SysEx { port: 0, data });
    processor
        .push_event(sysex(&all[..all.len() - 1]))
        .expect("all but one byte");
    assert_refused(
        processor.push_event(sysex(&all[..2])),
        PushErrorKind::Full,
        sysex(&all[..2]),
    );
    processor
        .push_event(sysex(&all[..1]))
        .expect("the last byte");
    run(&mut processor);
    let lengths = |controller: &mut Controller| -> Vec<u32> {
        heard(controller)
            .into_iter()
            .filter_map(|seen| match seen {
                Seen::SysEx(_, length, ..) => Some(length),
                _ => None,
            })
            .collect()
    };
    assert_eq!(lengths(&mut controller), [65535, 1]);
    assert_eq!(processor.counts().output_lost, Losses::ZERO);
    processor.push_event(sysex(&all)).expect("a full block's");
    run(&mut processor);
    assert_eq!(lengths(&mut controller), [65535, 1, 65536]);
    end(controller, processor);
}

/// Blocks with every kind of event pushed, and a plugin that writes every kind, with the output's lists full,
/// allocate and free nothing.
fn events_in_and_out_allocate_nothing(context: &CaseContext<'_>) {
    let (controller, mut processor) = start_with(context, spec::script::EMIT, |setup| {
        setup.capacity = Capacity {
            events: count(8),
            ..Capacity::default()
        };
    });
    let inputs = main_signal::<f32>(2, FRAMES);
    let mut outputs = Audio::<f32>::unwritten(2, FRAMES);
    let ins = [Planes::new(inputs.data(), inputs.channels()).expect("planes")];
    let channels = outputs.channels();
    let mut outs = [PlanesMut::new(outputs.data_mut(), channels).expect("planes")];
    let mut out = Output::new(&Capacity {
        out_events: count(1),
        out_param_changes: count(1),
        ..Capacity::default()
    });
    let pressure = Event::Midi {
        port: 0,
        channel: 0,
        message: Message::PolyphonicKeyPressure {
            note: key(60),
            pressure: U7::new(1).expect("a data byte"),
        },
    };
    let sysex = [0xf0; 100];
    let p = &mut processor;
    let fill = |p: &mut Processor<f32>| {
        let events = [
            on(60, None),
            expression(60, None, Expression::Pressure(n(0.5))),
            expression(60, None, Expression::Pan(Pan::new(0.0).expect("a pan"))),
            pressure,
            Event::SysEx {
                port: 0,
                data: &sysex,
            },
            off(60, None),
        ];
        for (at, what) in (0..).zip(events) {
            p.push_event(event(at, what)).expect("room");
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
    reset(&mut processor);
    end(controller, processor);
}
