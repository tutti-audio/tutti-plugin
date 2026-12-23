//! The cases of what a plugin writes: `Output::{events, params, lost}`, checked against what the test plugin writes in
//! its `Emit` mode. The list is in the test plugin's `emit_events`: notes, a channel voice message and parameter
//! values, among items neither list carries.

use crate::hosting::Processor;
use tutti_events::Timed;
use tutti_midi1::U7;
use tutti_midi1::channel_voice::Message;
use tutti_midi1::control_change::ControllerNumber;
use tutti_plugin_host::Output;
use tutti_plugin_types::{Capacity, EditKind, Notice, OutEvent, OutNoteId, ParamChange, ParamId};
use tutti_units::{Losses, Normalized, Samples, Velocity};

use crate::cases::{Case, Ctx, configure_controller, trigger_controller};
use crate::events::{count, key, start};
use crate::process::{Audio, end, main_signal, on_audio_thread, run_block};
use crate::{Format, spec};

const FRAMES: usize = 64;

/// What the test plugin writes of each format that neither list carries: CLAP a system message, a SysEx message, a
/// note-off of no one key, a note expression, a value of no parameter and one out of range; VST 3 a SysEx message and
/// the value of no parameter. CLAP's gesture there is an edit, so it is not counted.
fn not_carried(format: Format) -> u64 {
    match format {
        Format::Clap => 6,
        Format::Vst3 => 2,
    }
}

/// The cases of the output.
pub(crate) fn cases() -> Vec<(&'static str, Case)> {
    vec![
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
        ("a_block_says_whether_more_are_needed", a_status),
    ]
}

fn written(processor: &mut Processor<f32>, out: &mut Output) {
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    on_audio_thread(|| run_block(processor, out, &inputs, &mut outputs)).expect("a block");
}

fn note(on: bool, key_of: u8, velocity: f64, id: Option<i32>) -> OutEvent {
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

/// Notes with the ids the plugin gave them, its own range's included, and channel voice messages, by offset.
fn the_events_arrive(ctx: &Ctx<'_>) {
    let (controller, mut processor) = start(ctx, spec::script::EMIT);
    let mut out = Output::new(&Capacity::default());
    written(&mut processor, &mut out);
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
    let expected: Vec<Timed<OutEvent>> = match ctx.format {
        Format::Clap => vec![
            at(0, note(true, 60, 0.5, None)),
            at(0, note(true, 61, 0.75, Some(7))),
            at(1, controller_change),
            at(2, note(false, 61, 0.25, Some(7))),
        ],
        // The key pressure is half of its range, which is 63.5 of MIDI's 127.
        Format::Vst3 => {
            let pressure = Message::PolyphonicKeyPressure {
                note: key(60),
                pressure: U7::new(64).expect("a data byte"),
            };
            vec![
                at(0, note(true, 60, 0.5, None)),
                at(0, note(true, 61, 0.75, Some(-1000))),
                at(1, controller_change),
                at(2, note(false, 61, 0.25, Some(-1000))),
                at(2, midi(1, pressure)),
            ]
        }
    };
    assert_eq!(out.events(), expected, "the events the plugin wrote");
    end(controller, processor);
}

/// Every parameter change, with its offset, in offset order: the two parameters of a format that writes a queue for
/// each are merged.
fn the_values_arrive(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start(ctx, spec::script::EMIT);
    let mut out = Output::new(&Capacity::default());
    written(&mut processor, &mut out);
    assert_eq!(out.params(), values());
    assert_eq!(out.lost(), Losses::lost(not_carried(ctx.format)));
    assert_eq!(processor.counts().output_lost, Losses::ZERO);
    let gesture: Vec<Notice> = match ctx.format {
        Format::Clap => [EditKind::Begin, EditKind::End]
            .map(|kind| Notice::Edit {
                id: ParamId::new(spec::id::GAIN),
                kind,
            })
            .to_vec(),
        Format::Vst3 => Vec::new(),
    };
    assert_eq!(controller.take_notices(), gesture);
    end(controller, processor);
}

/// With room for two events and one value, the output keeps the first of each and counts the rest.
fn a_full_output(ctx: &Ctx<'_>) {
    let (controller, mut processor) = start(ctx, spec::script::EMIT);
    let mut out = Output::new(&Capacity {
        out_events: count(2),
        out_param_changes: count(1),
        ..Capacity::default()
    });
    written(&mut processor, &mut out);
    // Of the events, CLAP's four and VST 3's five, two are kept; of the three values, one.
    let more = match ctx.format {
        Format::Clap => 2 + 2,
        Format::Vst3 => 3 + 2,
    };
    assert_eq!(out.events().len(), 2);
    assert_eq!(out.params(), &values()[..1]);
    assert_eq!(out.lost(), Losses::lost(not_carried(ctx.format) + more));
    end(controller, processor);
}

/// Each block's lists are its own; the count is cumulative; a block that does not run leaves them empty.
fn each_block_anew(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start(ctx, spec::script::EMIT);
    let mut out = Output::new(&Capacity::default());
    written(&mut processor, &mut out);
    let events = out.events().to_vec();
    written(&mut processor, &mut out);
    assert_eq!(out.events(), events);
    assert_eq!(out.params(), values());
    assert_eq!(out.lost(), Losses::lost(2 * not_carried(ctx.format)));

    written(&mut processor, &mut out);
    configure_controller(&mut controller, spec::script::REFUSE_PROCESS);
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    on_audio_thread(|| run_block(&mut processor, &mut out, &inputs, &mut outputs))
        .expect_err("a failing block");
    assert!(out.events().is_empty() && out.params().is_empty());

    configure_controller(&mut controller, 0);
    written(&mut processor, &mut out);
    assert!(out.events().is_empty() && out.params().is_empty());
    end(controller, processor);
}

/// What the plugin answers to a block is what the block returns: CLAP's four answers, and `Continue` for VST 3, which
/// has none.
fn a_status(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = start(ctx, 0);
    let mut out = Output::new(&Capacity::default());
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    for (told, status) in spec::statuses(ctx.format) {
        trigger_controller(&mut controller, 0, told, None);
        let answered =
            on_audio_thread(|| run_block(&mut processor, &mut out, &inputs, &mut outputs));
        assert_eq!(answered.expect("a block"), status, "trigger {told}");
    }
    end(controller, processor);
}
