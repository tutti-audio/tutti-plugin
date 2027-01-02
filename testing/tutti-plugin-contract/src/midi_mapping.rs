//! The cases of VST 3's MIDI controller mapping (`IMidiMapping`): a control change, channel pressure or pitch bend
//! pushed to a plugin is a change of the parameter the plugin mapped it to, checked against the parameter changes the
//! test plugin records it was given. VST 3 scales a controller by `v / 127` and a pitch bend by `v / 16383` (the SDK's
//! own wrapper: `kMidiScaler` in `basewrapper.h`, `kPitchWheelScaler` in `basewrapper.cpp`). CLAP takes MIDI as it is,
//! which
//! `midi_messages_arrive` shows.

use crate::hosting::{Controller, Processor};
use assert_no_alloc::assert_no_alloc;
use tutti_buffers::{Planes, PlanesMut};
use tutti_events::Timed;
use tutti_midi1::channel_voice::Message;
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{U7, U14};
use tutti_plugin_host::{Output, Process};
use tutti_plugin_types::PushErrorKind;
use tutti_plugin_types::{Capacity, ErrorKind, Event, Notice, ParamChange, ParamId};
use tutti_units::{Losses, Samples};

use crate::cases::{
    Case, CaseContext, configure_controller, load, trigger_controller, trigger_plugin,
};
use crate::events::{
    Seen, assert_refused, count, event, heard, n, on, param_changes, push, push_value, reset, run,
    start, start_with,
};
use crate::process::{Audio, block, end, layout, main_signal, on_audio_thread, setup};
use crate::spec;

const FRAMES: usize = 64;

/// The cases of the mapping.
pub(crate) fn cases() -> Vec<(&'static str, Case)> {
    vec![
        (
            "a_mapped_message_is_a_point_at_its_offset",
            a_point_at_its_offset,
        ),
        ("each_controller_has_its_own_parameter", every_assignment),
        ("a_message_that_is_not_mapped_is_refused", not_mapped),
        (
            "a_read_only_parameter_is_given_its_controller",
            hidden_and_read_only,
        ),
        (
            "a_mapped_point_takes_the_room_of_a_change",
            the_room_of_a_change,
        ),
        ("a_change_wins_over_a_controller", the_change_wins),
        ("a_reset_lifts_the_pedals_that_are_down", pedals_are_lifted),
        (
            "controllers_and_changes_arrive_in_offset_order",
            pushed_in_turn,
        ),
        (
            "a_refused_block_drops_controllers",
            a_block_that_does_not_run,
        ),
        (
            "mapped_controllers_and_blocks_allocate_nothing",
            nothing_allocates,
        ),
        ("a_changed_mapping_is_read_again_at_the_take", remapped),
        (
            "a_mapping_changed_during_activation_is_the_one_used",
            remapped_at_activation,
        ),
    ]
}

fn midi(port: u16, channel: u16, message: Message) -> Event<'static> {
    Event::Midi {
        port,
        channel,
        message,
    }
}

fn seven(value: u8) -> U7 {
    U7::new(value).expect("a data byte")
}

fn control(controller: u8, value: u8) -> Message {
    Message::ControlChange {
        controller: ControllerNumber::new(controller).expect("a controller"),
        value: seven(value),
    }
}

fn bend(value: u16) -> Message {
    Message::PitchBend(U14::new(value).expect("a bend"))
}

fn pressure(value: u8) -> Message {
    Message::ChannelPressure(seven(value))
}

fn of_127(value: u8) -> f64 {
    f64::from(value) / 127.0
}

/// The points at each of `offsets`, as `(offset, parameter, value)` in that order: the points that keep a value before
/// a change are at other offsets.
fn at(controller: &mut Controller, offsets: &[u32]) -> Vec<(u32, u32, f64)> {
    let mut found: Vec<(u32, u32, f64)> = param_changes(controller)
        .into_iter()
        .filter(|p| offsets.contains(&p.2))
        .map(|(id, value, offset)| (offset, id, value))
        .collect();
    found.sort_by_key(|p| (p.0, p.1));
    found
}

/// CC 74 at 64, a centred pitch bend and a channel pressure of 100 are changes of `Gain`, `Tone` and `Mode` at their
/// offsets, and the plugin is given no event for any of them.
fn a_point_at_its_offset(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    push(&mut processor, 10, midi(0, 0, control(74, 64)));
    push(&mut processor, 20, midi(0, 0, bend(8192)));
    push(&mut processor, 30, midi(0, 0, pressure(100)));
    run(&mut processor);
    let (gain, mode, tone) = (spec::id::GAIN, spec::id::MODE, spec::id::TONE);
    assert_eq!(
        at(&mut controller, &[10, 20, 30]),
        [
            (10, gain, of_127(64)),
            (20, tone, 8192.0 / 16383.0),
            (30, mode, of_127(100)),
        ]
    );
    // A step, as a pushed change is: `Gain` is at 0.5 until the sample before.
    assert_eq!(at(&mut controller, &[9]), [(9, gain, 0.5)]);
    let all = heard(&mut controller);
    assert!(all.iter().all(|s| matches!(s, Seen::Param(..))), "{all:?}");
    run(&mut processor);
    assert_eq!(heard(&mut controller), all, "sent once");
    assert_eq!(processor.counts().input_events_lost, Losses::ZERO);
    assert_eq!(processor.counts().input_params_lost, Losses::ZERO);
    end(controller, processor);
}

/// Every entry of the test plugin's table, with the second note input on: the message of its controller on its port and
/// channel is a change of its parameter, and one mapped to an id the plugin did not declare is refused.
fn every_assignment(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, spec::script::SECOND_NOTE_INPUT);
    let mut expected = Vec::new();
    for (place, &(port, channel, number, id)) in (0_u8..).zip(&spec::VST3_MAPPING) {
        let value = place + 1;
        let (message, normalized) = match number {
            128 => (pressure(value), of_127(value)),
            129 => (
                bend(u16::from(value) * 1000),
                f64::from(u16::from(value) * 1000) / 16383.0,
            ),
            _ => (
                control(u8::try_from(number).expect("a controller"), value),
                of_127(value),
            ),
        };
        // An odd offset, so the point that keeps the value before is at an even one.
        let offset = 2 * usize::from(place) + 1;
        let what = event(offset, midi(port, channel, message));
        if id == spec::UNDECLARED {
            assert_refused(
                processor.push_event(what),
                PushErrorKind::UnsupportedEvent,
                what,
            );
        } else {
            push(&mut processor, offset, what.value);
            let offset = u32::try_from(offset).expect("an offset");
            expected.push((offset, id, normalized));
        }
    }
    run(&mut processor);
    let offsets: Vec<u32> = expected.iter().map(|p| p.0).collect();
    assert_eq!(at(&mut controller, &offsets), expected);
    end(controller, processor);
}

/// A controller the plugin maps nothing to, on this channel or at all, a controller mapped to no parameter of the
/// plugin, and a program change are refused and come back.
fn not_mapped(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let refused = [
        (PushErrorKind::UnsupportedEvent, midi(0, 0, control(75, 1))),
        (PushErrorKind::UnsupportedEvent, midi(0, 2, control(74, 1))),
        (PushErrorKind::UnsupportedEvent, midi(0, 1, bend(1))),
        (PushErrorKind::UnsupportedEvent, midi(0, 1, pressure(1))),
        (PushErrorKind::UnsupportedEvent, midi(0, 0, control(3, 1))),
        (
            PushErrorKind::UnsupportedEvent,
            midi(0, 0, Message::ProgramChange(seven(1))),
        ),
        // The test plugin names a parameter for bus 1, which this activation does not have.
        (PushErrorKind::NoSuchPort, midi(1, 0, control(74, 1))),
        (PushErrorKind::NoSuchChannel, midi(0, 16, control(74, 1))),
    ];
    for (kind, what) in refused {
        let what = event(0, what);
        assert_refused(processor.push_event(what), kind, what);
    }
    assert_eq!(
        processor.counts().input_events_lost,
        Losses::refused(refused.len() as u64)
    );
    run(&mut processor);
    assert_eq!(heard(&mut controller), []);
    end(controller, processor);
}

/// The plugin mapped the controller, so it is given the change although no app can push one to that parameter.
fn hidden_and_read_only(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let (hidden, meter) = (spec::id::HIDDEN, spec::id::METER);
    for id in [hidden, meter] {
        let change = Timed::new(
            Samples::ZERO,
            ParamChange {
                id: ParamId::new(id),
                value: n(1.0),
            },
        );
        assert_refused(
            processor.push_param(change),
            PushErrorKind::ReadOnly,
            change,
        );
    }
    push(&mut processor, 0, midi(0, 0, control(1, 127)));
    push(&mut processor, 0, midi(0, 0, control(2, 127)));
    run(&mut processor);
    assert_eq!(
        at(&mut controller, &[0]),
        [(0, meter, 1.0), (0, hidden, 1.0)]
    );
    end(controller, processor);
}

/// With room for two parameter changes a block and one event, a note and two controllers fit; a third change, of either
/// call, is refused `Full`, a set value waits, and the next block has its room again.
fn the_room_of_a_change(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity = Capacity {
            events: count(1),
            param_changes: count(2),
            ..Capacity::default()
        };
    });
    let (gain, mode, tone) = (spec::id::GAIN, spec::id::MODE, spec::id::TONE);
    controller
        .set(ParamId::new(mode), n(1.0))
        .expect("a set value");
    push(&mut processor, 0, midi(0, 0, control(74, 127)));
    push(&mut processor, 0, on(60, Some(1)));
    push(&mut processor, 0, midi(0, 0, bend(16383)));
    let third = event(0, midi(0, 0, pressure(1)));
    assert_refused(processor.push_event(third), PushErrorKind::Full, third);
    let third = Timed::new(
        Samples::ZERO,
        ParamChange {
            id: ParamId::new(gain),
            value: n(0.0),
        },
    );
    assert_refused(processor.push_param(third), PushErrorKind::Full, third);
    run(&mut processor);
    assert_eq!(at(&mut controller, &[0]), [(0, gain, 1.0), (0, tone, 1.0)]);
    assert_eq!(controller.pending().len(), 1, "the value waits");
    assert_eq!(processor.counts().input_events_lost, Losses::refused(1));
    assert_eq!(processor.counts().input_params_lost, Losses::refused(1));
    push(&mut processor, 0, midi(0, 0, pressure(127)));
    run(&mut processor);
    assert_eq!(controller.pending().len(), 0);
    let last = *param_changes(&mut controller).last().expect("a change");
    assert_eq!(last, (mode, 1.0, 0));
    end(controller, processor);
}

/// At one offset a change pushed by name is what the parameter has, whichever was pushed first; a controller in turn
/// wins over a value set before the block.
fn the_change_wins(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = spec::id::GAIN;
    push_value(&mut processor, 10, gain, 0.25);
    push(&mut processor, 10, midi(0, 0, control(74, 64)));
    run(&mut processor);
    assert_eq!(
        param_changes(&mut controller),
        [(gain, 0.5, 9), (gain, 0.25, 10)]
    );

    push(&mut processor, 0, midi(0, 0, control(74, 64)));
    push_value(&mut processor, 0, gain, 0.75);
    run(&mut processor);
    assert_eq!(param_changes(&mut controller)[2..], [(gain, 0.75, 0)]);

    controller
        .set(ParamId::new(gain), n(0.5))
        .expect("a set value");
    push(&mut processor, 0, midi(0, 0, control(74, 127)));
    run(&mut processor);
    assert_eq!(param_changes(&mut controller)[3..], [(gain, 1.0, 0)]);
    end(controller, processor);
}

/// Each call's offsets are in order on their own, the mapped messages among the events: the plugin is given the changes
/// of both in one order.
fn pushed_in_turn(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = spec::id::GAIN;
    let cc = |value| midi(0, 0, control(74, value));
    push_value(&mut processor, 5, gain, 0.25);
    push(&mut processor, 2, cc(0));
    push_value(&mut processor, 30, gain, 0.75);
    push(&mut processor, 10, cc(127));
    push(&mut processor, 40, cc(64));
    for late in [on(60, Some(1)), cc(1)] {
        let late = event(39, late);
        assert_refused(processor.push_event(late), PushErrorKind::Unsorted, late);
    }
    push(&mut processor, 45, on(60, Some(1)));
    let late = event(44, cc(1));
    assert_refused(processor.push_event(late), PushErrorKind::Unsorted, late);
    let past = event(256, cc(1));
    assert_refused(processor.push_event(past), PushErrorKind::PastBlock, past);
    run(&mut processor);
    let given: Vec<(u32, f64)> = param_changes(&mut controller)
        .iter()
        .map(|p| (p.2, p.1))
        .collect();
    assert_eq!(
        given,
        [
            (1, 0.5),
            (2, 0.0),
            (4, 0.0),
            (5, 0.25),
            (9, 0.25),
            (10, 1.0),
            (29, 1.0),
            (30, 0.75),
            (39, 0.75),
            (40, of_127(64)),
        ]
    );
    end(controller, processor);
}

/// A pedal put down as a controller is its parameter, so a reset puts that back at 0, before what is pushed for the
/// block, and once.
fn pedals_are_lifted(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    push(&mut processor, 0, midi(0, 0, control(64, 127)));
    run(&mut processor);
    heard(&mut controller);
    reset(&mut processor);
    push(&mut processor, 5, midi(0, 0, control(74, 64)));
    run(&mut processor);
    // A step: where the parameter was, and where it goes.
    assert_eq!(
        at(&mut controller, &[0]),
        [(0, spec::id::TONE, 1.0), (0, spec::id::TONE, 0.0)]
    );
    let all = heard(&mut controller);
    reset(&mut processor);
    run(&mut processor);
    assert_eq!(heard(&mut controller), all, "lifted once");
    assert_eq!(processor.counts().input_events_lost, Losses::ZERO);
    end(controller, processor);
}

/// A block past whose frames a controller was pushed, and one the plugin fails: the controllers are counted with the
/// events and the changes with the changes, and neither is sent later.
fn a_block_that_does_not_run(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let cc = midi(0, 0, control(74, 64));
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    push_value(&mut processor, 0, spec::id::GAIN, 0.25);
    push(&mut processor, FRAMES, cc);
    let error = block(&mut processor, FRAMES, None, &inputs, &mut outputs)
        .expect_err("a controller past the block");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert_eq!(processor.counts().input_events_lost, Losses::refused(1));
    assert_eq!(processor.counts().input_params_lost, Losses::refused(1));

    configure_controller(&mut controller, spec::script::REFUSE_PROCESS);
    push_value(&mut processor, 1, spec::id::GAIN, 0.25);
    push(&mut processor, 0, cc);
    push(&mut processor, 2, cc);
    block(&mut processor, FRAMES, None, &inputs, &mut outputs).expect_err("a failing block");
    assert_eq!(processor.counts().input_events_lost, Losses::refused(3));
    assert_eq!(processor.counts().input_params_lost, Losses::refused(2));
    configure_controller(&mut controller, 0);
    let before = heard(&mut controller).len();
    run(&mut processor);
    assert_eq!(heard(&mut controller).len(), before);
    end(controller, processor);
}

/// A burst of mapped controllers beside pushed changes, more than the block holds, then blocks and a reset: nothing
/// is allocated or freed, the sort of the two calls' changes included. There are changes enough that a sort which needs
/// scratch room could not keep it on the stack.
fn nothing_allocates(context: &CaseContext<'_>) {
    let (controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.param_changes = count(512);
    });
    let inputs = main_signal::<f32>(2, FRAMES);
    let mut outputs = Audio::<f32>::unwritten(2, FRAMES);
    let ins = [Planes::new(inputs.data(), inputs.channels()).expect("planes")];
    let channels = outputs.channels();
    let mut outs = [PlanesMut::new(outputs.data_mut(), channels).expect("planes")];
    let mut out = Output::new(&Capacity::default());
    let p = &mut processor;
    let fill = |p: &mut Processor<f32>| {
        for i in 0..192 {
            let change = ParamChange {
                id: ParamId::new(spec::id::TONE),
                value: n(0.25),
            };
            p.push_param(Timed::new(Samples::new(i / 4), change))
                .expect("room");
        }
        let messages = [control(74, 5), bend(7), pressure(9)];
        // One more than the room left.
        for (i, message) in (0..321).zip(messages.into_iter().cycle()) {
            let _ = p.push_event(event(i / 6, midi(0, 0, message)));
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
    assert_eq!(processor.counts().input_events_lost, Losses::refused(3));
    reset(&mut processor);
    end(controller, processor);
}

/// What the test plugin maps once its mapping has changed, and that a controller it no longer maps is refused.
fn assert_remapped(controller: &mut Controller, processor: &mut Processor<f32>, offset: usize) {
    let gone = event(offset, midi(0, 0, bend(1)));
    assert_refused(
        processor.push_event(gone),
        PushErrorKind::UnsupportedEvent,
        gone,
    );
    push(processor, offset, midi(0, 0, control(74, 127)));
    push(processor, offset, midi(0, 0, control(75, 127)));
    run(processor);
    let at_offset = u32::try_from(offset).expect("an offset");
    assert_eq!(
        at(controller, &[at_offset]),
        [
            (at_offset, spec::id::MODE, 1.0),
            (at_offset, spec::id::TONE, 1.0)
        ]
    );
}

const PARAMS_TO_LIST: Notice = Notice::ParamsChanged {
    values: false,
    info: true,
};

/// The mapping changes while the plugin runs: the old one stays until the take, which reads the new one for the
/// processor and says the parameters are to be listed again. A message pushed before the take keeps its parameter.
fn remapped(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    trigger_controller(&mut controller, 0, spec::trigger::REMAP, None);
    push(&mut processor, 11, midi(0, 0, control(74, 127)));
    assert_eq!(controller.take_notices(), [PARAMS_TO_LIST]);
    run(&mut processor);
    assert_eq!(
        at(&mut controller, &[11]),
        [(11, spec::id::GAIN, 1.0)],
        "pushed before the take"
    );
    assert_remapped(&mut controller, &mut processor, 21);
    assert_eq!(controller.take_notices(), []);
    end(controller, processor);
}

fn remapped_at_activation(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, spec::trigger::REMAP_AT_ACTIVATION);
    let (mut controller, mut processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    assert_remapped(&mut controller, &mut processor, 21);
    assert_eq!(controller.take_notices(), [PARAMS_TO_LIST]);
    end(controller, processor);
}
