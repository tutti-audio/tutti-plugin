//! The cases of parameter modulation: `Processor::push_modulation`, checked against the CLAP events the test plugin
//! records it was given. VST 3 has no modulation, so there it is only refused.

use crate::hosting::{Controller, Processor};
use assert_no_alloc::assert_no_alloc;
use tutti_buffers::{Planes, PlanesMut};
use tutti_events::Timed;
use tutti_plugin_host::{Output, Process};
use tutti_plugin_types::PushErrorKind;
use tutti_plugin_types::{Capacity, ErrorKind, ParamId, ParamModulation};
use tutti_shared_plugin::transcript::Kind;
use tutti_units::{Bipolar, Losses, Samples};

use crate::cases::{Case, CaseContext, configure_controller, controller_transcripts};
use crate::events::{
    Seen, address, assert_refused, change, count, heard, n, on, param_changes, push, push_value,
    reset, run, start, start_with,
};
use crate::process::{Audio, block, end, main_signal, on_audio_thread};
use crate::{Format, spec};

/// The cases of parameter modulation.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    if !spec::modulatable(format) {
        return vec![("no_parameter_is_modulatable", not_modulatable)];
    }
    vec![
        ("a_modulation_arrives_after_the_value", arrives),
        ("a_modulation_is_no_value", is_no_value),
        ("modulations_share_the_changes_room", shares_the_room),
        ("a_refused_modulation_is_given_back", refused),
        ("a_refused_block_drops_its_modulation", dropped),
        ("a_modulation_waits_through_a_flush", given_once),
        ("modulations_allocate_nothing", nothing_allocates),
    ]
}

fn modulation(at: usize, id: u32, amount: f64) -> Timed<ParamModulation> {
    let modulation = ParamModulation {
        id: ParamId::new(id),
        amount: Bipolar::new(amount).expect("an amount"),
    };
    Timed::new(Samples::new(at), modulation)
}

fn push_modulation(processor: &mut Processor<f32>, at: usize, id: u32, amount: f64) {
    processor
        .push_modulation(modulation(at, id, amount))
        .unwrap_or_else(|e| panic!("modulate {id} by {amount} at {at}: {e}"));
}

/// VST 3 has no modulation: every push is refused as such, a read-only parameter's too, and nothing reaches the
/// plugin.
fn not_modulatable(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    for id in [spec::id::GAIN, spec::id::METER] {
        let item = modulation(0, id, 0.25);
        assert_refused(
            processor.push_modulation(item),
            PushErrorKind::NotModulatable,
            item,
        );
    }
    assert_eq!(processor.counts().input_params_lost, Losses::refused(2));
    run(&mut processor);
    assert_eq!(heard(&mut controller), []);
    end(controller, processor);
}

const FRAMES: usize = 64;

/// `(parameter, plain amount, offset)` of each modulation.
fn modulations(controller: &mut Controller) -> Vec<(u32, f64, u32)> {
    heard(controller)
        .into_iter()
        .filter_map(|seen| match seen {
            Seen::Modulation(id, amount, at) => Some((id, amount, at)),
            _ => None,
        })
        .collect()
}

/// `Gain`'s range is -12 to 0 dB, so an amount is 12 times itself. Each arrives at its offset with the
/// parameter's cookie, after the parameter's value there and before the notes there, whatever order the calls
/// were made in.
fn arrives(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = spec::id::GAIN;
    push_modulation(&mut processor, 10, gain, 0.25);
    push_value(&mut processor, 10, gain, 0.25);
    push(&mut processor, 20, on(60, Some(1)));
    push_modulation(&mut processor, 20, gain, -0.5);
    push(&mut processor, 25, on(61, Some(2)));
    push_modulation(&mut processor, 30, gain, 0.0);
    push_modulation(&mut processor, 40, gain, 1.0);
    push_value(&mut processor, 40, gain, 0.5);
    run(&mut processor);
    assert_eq!(
        heard(&mut controller),
        [
            Seen::Param(gain, -9.0, 10),
            Seen::Modulation(gain, 3.0, 10),
            Seen::Modulation(gain, -6.0, 20),
            Seen::Note(true, address(60), 1, 20, 0.5),
            Seen::Note(true, address(61), 2, 25, 0.5),
            Seen::Modulation(gain, 0.0, 30),
            Seen::Param(gain, -6.0, 40),
            Seen::Modulation(gain, 12.0, 40),
        ]
    );
    let cookies: Vec<f64> = controller_transcripts(&mut controller)[0]
        .of(Kind::ParamCookie)
        .map(|r| r.value)
        .collect();
    assert_eq!(cookies, [1.0; 6]);
    assert_eq!(processor.counts().input_params_lost, Losses::ZERO);
    end(controller, processor);
}

/// The value, the saved state, the waiting values and the edits are as they were.
fn is_no_value(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = ParamId::new(spec::id::GAIN);
    push_modulation(&mut processor, 0, spec::id::GAIN, 0.25);
    run(&mut processor);
    assert_eq!(modulations(&mut controller), [(spec::id::GAIN, 3.0, 0)]);
    // `Gain`'s default, -6 dB, is half its range.
    assert_eq!(controller.value(gain).expect("a value"), n(0.5));
    let saved = controller_transcripts(&mut controller)[0].values;
    assert_eq!(saved[spec::id::GAIN as usize], 0.5);
    assert_eq!(controller.pending().len(), 0);
    assert_eq!(controller.take_notices(), []);
    end(controller, processor);
}

/// With room for two parameter changes a block, two modulations and changes are all there is room for, and a set value
/// waits.
fn shares_the_room(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.param_changes = count(2);
    });
    let (gain, mode, tone) = (spec::id::GAIN, spec::id::MODE, spec::id::TONE);
    controller
        .set(ParamId::new(mode), n(1.0))
        .expect("a set value");
    push_modulation(&mut processor, 0, gain, 0.25);
    push_value(&mut processor, 0, tone, 0.5);
    let third = modulation(0, gain, 0.5);
    assert_refused(processor.push_modulation(third), PushErrorKind::Full, third);
    let third = change(0, gain, 0.5);
    assert_refused(processor.push_param(third), PushErrorKind::Full, third);
    run(&mut processor);
    let ids: Vec<u32> = param_changes(&mut controller).iter().map(|p| p.0).collect();
    assert_eq!(ids, [tone]);
    assert_eq!(modulations(&mut controller), [(gain, 3.0, 0)]);
    assert_eq!(controller.pending().len(), 1, "the value waits");
    // The next block has its room again, the value first.
    run(&mut processor);
    assert_eq!(controller.pending().len(), 0);
    assert_eq!(processor.counts().input_params_lost, Losses::refused(2));
    end(controller, processor);
}

fn refused(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = spec::id::GAIN;
    push_modulation(&mut processor, 10, gain, 0.25);
    let refusals = [
        (PushErrorKind::NoSuchParam, modulation(10, 99, 0.5)),
        (
            PushErrorKind::NotModulatable,
            modulation(10, spec::id::MODE, 0.5),
        ),
        // `Meter` is declared modulatable and read-only.
        (
            PushErrorKind::ReadOnly,
            modulation(10, spec::id::METER, 0.5),
        ),
        (PushErrorKind::PastBlock, modulation(256, gain, 0.5)),
        (PushErrorKind::Unsorted, modulation(9, gain, 0.5)),
    ];
    for (kind, item) in refusals {
        assert_refused(processor.push_modulation(item), kind, item);
    }
    assert_eq!(processor.counts().input_params_lost, Losses::refused(5));
    // The changes are in an order of their own.
    push_value(&mut processor, 9, gain, 0.25);
    run(&mut processor);
    assert_eq!(modulations(&mut controller), [(gain, 3.0, 10)]);
    end(controller, processor);
}

/// A modulation at or past the block's frames, or of a block the plugin fails, is counted and not sent later.
fn dropped(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = spec::id::GAIN;
    push_modulation(&mut processor, FRAMES, gain, 0.25);
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    let error = block(&mut processor, FRAMES, None, &inputs, &mut outputs)
        .expect_err("a modulation past the block");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert_eq!(processor.counts().input_params_lost, Losses::refused(1));
    run(&mut processor);
    assert_eq!(modulations(&mut controller), []);
    configure_controller(&mut controller, spec::script::REFUSE_PROCESS);
    push_modulation(&mut processor, 0, gain, 0.25);
    block(&mut processor, FRAMES, None, &inputs, &mut outputs).expect_err("a failing block");
    assert_eq!(processor.counts().input_params_lost, Losses::refused(2));
    configure_controller(&mut controller, 0);
    let before = heard(&mut controller).len();
    run(&mut processor);
    assert_eq!(heard(&mut controller).len(), before);
    end(controller, processor);
}

/// Neither a later block, a reset nor a flush sends a modulation again, and a flush leaves a pushed one for the
/// next block.
fn given_once(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = start(context, 0);
    let gain = spec::id::GAIN;
    push_modulation(&mut processor, 0, gain, 0.25);
    run(&mut processor);
    reset(&mut processor);
    run(&mut processor);
    push_modulation(&mut processor, 5, gain, -0.25);
    let mut out = Output::new(&Capacity::default());
    on_audio_thread(|| processor.flush(&mut out)).expect("a flush");
    assert_eq!(modulations(&mut controller), [(gain, 3.0, 0)]);
    run(&mut processor);
    assert_eq!(
        modulations(&mut controller),
        [(gain, 3.0, 0), (gain, -3.0, 5)]
    );
    end(controller, processor);
}

/// Pushes, to a full list and past it, and the blocks that deliver them allocate and free nothing.
fn nothing_allocates(context: &CaseContext<'_>) {
    let (controller, mut processor) = start_with(context, 0, |setup| {
        setup.capacity.param_changes = count(4);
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
                for at in 0..5 {
                    let _ = p.push_modulation(modulation(at, spec::id::GAIN, 0.25));
                }
                let call = Process::<f32>::new(Samples::new(FRAMES))
                    .audio_in(&ins)
                    .audio_out(&mut outs);
                p.process(call, &mut out).expect("a block");
            }
        });
    });
    assert_eq!(processor.counts().input_params_lost, Losses::refused(3));
    end(controller, processor);
}
