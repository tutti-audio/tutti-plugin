//! The cases of the note choke: `Event::NoteChoke`, checked against the CLAP events the test plugin records it was
//! given. VST 3 has no choke, so there it is only refused.

use crate::hosting::Controller;
use assert_no_alloc::assert_no_alloc;
use tutti_buffers::{Planes, PlanesMut};
use tutti_plugin_host::{Output, Process};
use tutti_plugin_types::PushErrorKind;
use tutti_plugin_types::{Capacity, Event, NoteId};
use tutti_units::{Losses, Samples};

use crate::cases::{Case, CaseContext, configure_controller};
use crate::events::{
    Seen, address, assert_refused, count, event, heard, key, off, on, push, reset, run, start,
    start_with, told_id,
};
use crate::process::{Audio, block, end, main_signal, on_audio_thread};
use crate::{Format, spec};

const FRAMES: usize = 64;

/// The cases of the note choke.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    if !spec::chokes(format) {
        return vec![("a_choke_is_not_delivered", not_delivered)];
    }
    vec![
        ("a_choke_of_an_id_chokes_that_note", of_an_id),
        ("a_choke_with_no_id_chokes_every_note_of_the_key", of_a_key),
        (
            "at_one_offset_chokes_and_note_ons_keep_their_order",
            at_one_offset,
        ),
        (
            "a_block_that_does_not_run_chokes_nothing",
            of_a_failed_block,
        ),
        ("a_midi_only_port_is_given_no_choke", not_delivered_as_midi),
        ("chokes_allocate_nothing", nothing_allocates),
    ]
}

fn choke(raw: u8, id: Option<i32>) -> Event<'static> {
    Event::NoteChoke {
        port: 0,
        channel: 0,
        key: key(raw),
        id: id.map(|id| NoteId::new(id).expect("an id")),
    }
}

/// What the plugin was given after its first `skip` events: `(what, key, note id, offset)`.
fn given(controller: &mut Controller, skip: usize) -> Vec<(&'static str, u32, i32, u32)> {
    heard(controller)
        .into_iter()
        .skip(skip)
        .map(|seen| match seen {
            Seen::Note(on, at_key, id, at, _) => (if on { "on" } else { "off" }, at_key, id, at),
            Seen::Choke(at_key, id, at) => ("choke", at_key, id, at),
            other => panic!("no note: {other:?}"),
        })
        .collect()
}

/// Of two notes on one key, the one named is choked, and a reset stops only the other.
fn of_an_id(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let k = address(60);
    push(&mut processor, 0, on(60, Some(1)));
    push(&mut processor, 0, on(60, Some(2)));
    push(&mut processor, 10, choke(60, Some(2)));
    run(&mut processor);
    assert_eq!(given(&mut controller, 2), [("choke", k, 2, 10)]);
    reset(&mut processor);
    run(&mut processor);
    assert_eq!(given(&mut controller, 3), [("off", k, 1, 0)]);
    end(controller, processor);
}

/// A choke with no id is one event with CLAP's wildcard, for every note of its key, sounding since this block or an
/// earlier one: none of them is owed a note-off, and another key's note is.
fn of_a_key(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::NOTES);
    push(&mut processor, 0, on(61, Some(1)));
    push(&mut processor, 0, on(60, Some(3)));
    run(&mut processor);
    push(&mut processor, 0, on(61, Some(2)));
    push(&mut processor, 10, choke(61, None));
    let out = run(&mut processor);
    // The test plugin renders the highest key down.
    assert_eq!((out[9], out[10]), (61.0, 60.0), "the key is silent");
    assert_eq!(given(&mut controller, 3), [("choke", address(61), -1, 10)]);
    reset(&mut processor);
    run(&mut processor);
    assert_eq!(given(&mut controller, 4), [("off", address(60), 3, 0)]);
    end(controller, processor);
}

/// A choke pushed before a note-on at its offset comes before it, so the new note sounds, whether the key had a note
/// down or only a release tail; one pushed after it chokes it too.
fn at_one_offset(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let (k, other) = (address(60), address(62));
    push(&mut processor, 0, on(60, Some(1)));
    run(&mut processor);
    push(&mut processor, 10, off(60, Some(1)));
    // Only the released note's tail is there to cut.
    push(&mut processor, 20, choke(60, None));
    push(&mut processor, 20, on(60, Some(2)));
    push(&mut processor, 30, on(62, Some(3)));
    push(&mut processor, 30, choke(62, None));
    push(&mut processor, 40, on(62, Some(4)));
    push(&mut processor, 40, choke(62, Some(4)));
    run(&mut processor);
    assert_eq!(
        given(&mut controller, 1),
        [
            ("off", k, 1, 10),
            ("choke", k, -1, 20),
            ("on", k, 2, 20),
            ("on", other, 3, 30),
            ("choke", other, -1, 30),
            ("on", other, 4, 40),
            ("choke", other, 4, 40),
        ]
    );
    reset(&mut processor);
    run(&mut processor);
    assert_eq!(given(&mut controller, 8), [("off", k, 2, 0)]);
    // A note-off pushed after the choke of its note goes where it was pushed, naming no note.
    push(&mut processor, 0, on(60, Some(5)));
    run(&mut processor);
    push(&mut processor, 8, choke(60, None));
    push(&mut processor, 8, off(60, None));
    push(&mut processor, 8, on(60, Some(6)));
    run(&mut processor);
    reset(&mut processor);
    run(&mut processor);
    assert_eq!(
        given(&mut controller, 10),
        [
            ("choke", k, -1, 8),
            ("off", k, -1, 8),
            ("on", k, 6, 8),
            ("off", k, 6, 0),
        ]
    );
    end(controller, processor);
}

/// A choke of a block the plugin fails is counted, and the note it named still sounds: a reset stops it.
fn of_a_failed_block(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    push(&mut processor, 0, on(60, Some(1)));
    run(&mut processor);
    configure_controller(&mut controller, spec::script::REFUSE_PROCESS);
    push(&mut processor, 0, choke(60, None));
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(&mut processor, FRAMES, None, &inputs, &mut outputs).expect_err("a failing block");
    assert_eq!(processor.counts().input_events_lost, Losses::refused(1));
    configure_controller(&mut controller, 0);
    let before = heard(&mut controller).len();
    reset(&mut processor);
    run(&mut processor);
    assert_eq!(given(&mut controller, before), [("off", address(60), 1, 0)]);
    end(controller, processor);
}

/// VST 3 has no choke: it is refused, no note-off stands in for it, and the note sounds on.
fn not_delivered(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    push(&mut processor, 0, on(60, Some(1)));
    let item = event(0, choke(60, Some(1)));
    assert_refused(
        processor.push_event(item),
        PushErrorKind::UnsupportedEvent,
        item,
    );
    assert_eq!(processor.counts().input_events_lost, Losses::refused(1));
    run(&mut processor);
    assert_eq!(
        given(&mut controller, 0),
        [("on", address(60), told_id(context.format, 1), 0)]
    );
    reset(&mut processor);
    run(&mut processor);
    assert_eq!(
        given(&mut controller, 1),
        [("off", address(60), told_id(context.format, 1), 0)]
    );
    end(controller, processor);
}

/// MIDI has no choke either, so a port that takes MIDI alone refuses it.
fn not_delivered_as_midi(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::MIDI_NOTES_ONLY);
    let item = event(0, choke(60, None));
    assert_refused(
        processor.push_event(item),
        PushErrorKind::UnsupportedEvent,
        item,
    );
    run(&mut processor);
    assert_eq!(heard(&mut controller), []);
    end(controller, processor);
}

/// Chokes of a full note table, and the blocks that deliver them, allocate and free nothing.
fn nothing_allocates(context: &CaseContext<'_>) {
    let (controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.notes = count(4);
    });
    let inputs = main_signal::<f32>(2, FRAMES);
    let mut outputs = Audio::<f32>::unwritten(2, FRAMES);
    let ins = [Planes::new(inputs.data(), inputs.channels()).expect("planes")];
    let channels = outputs.channels();
    let mut outs = [PlanesMut::new(outputs.data_mut(), channels).expect("planes")];
    let mut out = Output::new(&Capacity::default());
    let p = &mut processor;
    on_audio_thread(|| {
        assert_no_alloc(|| {
            for _ in 0..3 {
                for at in 0..4 {
                    let _ = p.push_event(event(at, on(60, None)));
                }
                let _ = p.push_event(event(8, choke(60, None)));
                let call = Process::<f32>::new(Samples::new(FRAMES))
                    .audio_in(&ins)
                    .audio_out(&mut outs);
                p.process(call, &mut out).expect("a block");
            }
        });
    });
    // Each block's chokes made room for the next block's notes.
    assert_eq!(processor.counts().notes_untracked, 0);
    end(controller, processor);
}
