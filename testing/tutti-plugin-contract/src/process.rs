//! The cases of the audio path: `Processor::process`. Every block runs inside `assert_no_alloc`, on a thread
//! that is not the plugin's, and the contract binary installs the allocator that aborts on an allocation or a free.
//!
//! The signals are whole numbers, exact in both widths: `main[c][i] = 1000c + i` and `aux[i] = 5000 + i`.

use assert_no_alloc::assert_no_alloc;
use tutti_buffers::{ChannelCount, ChannelMap, Float, MaxBlock, Planes, PlanesMut};
use tutti_plugin_host::{Controller, Output, Process, ProcessError, Processor};
use tutti_plugin_types::{Capacity, ErrorKind, Layout, Setup};
use tutti_shared_plugin::transcript::{Kind, Saved};
use tutti_units::{Frame, Losses, SampleRate, Samples};

use crate::cases::{
    Case, Ctx, configure, configure_controller, controller_transcripts, load, transcripts,
};
use crate::{Format, spec};

/// The largest block of every case's activation.
const MAX_BLOCK: usize = 256;
/// The frames of an ordinary block.
const FRAMES: usize = 64;

/// The cases of the audio path.
pub(crate) fn cases(_format: Format) -> Vec<(&'static str, Case)> {
    vec![
        ("a_block_hears_the_main_and_aux_inputs", |ctx| {
            hears_both::<f32>(ctx);
        }),
        ("a_block_runs_in_f64", |ctx| hears_both::<f64>(ctx)),
        (
            "an_inactive_aux_input_is_silent_to_the_plugin",
            an_inactive_aux_input_is_silent,
        ),
        (
            "an_inactive_output_takes_no_view",
            an_inactive_output_takes_no_view,
        ),
        ("a_mono_layout_processes_mono", a_mono_layout_processes_mono),
        (
            "each_block_tells_its_frames_time_and_ports",
            each_block_tells_its_frames_time_and_ports,
        ),
        (
            "processing_starts_with_the_first_block",
            processing_starts_with_the_first_block,
        ),
        (
            "deactivation_stops_processing",
            deactivation_stops_processing,
        ),
        (
            "a_failing_block_is_an_error_and_counted",
            a_failing_block_is_an_error_and_counted,
        ),
        (
            "a_block_that_does_not_fit_is_invalid_input",
            a_block_that_does_not_fit_is_invalid_input,
        ),
        (
            "a_processor_whose_controller_was_dropped_is_gone",
            a_processor_whose_controller_was_dropped_is_gone,
        ),
        (
            "a_block_on_the_plugins_main_thread_is_refused",
            a_block_on_the_plugins_main_thread_is_refused,
        ),
    ]
}

/// A block's frames, its input views and its output room.
type Misfit = (usize, Vec<Audio<f32>>, Vec<Audio<f32>>);

/// A port's planar samples.
#[derive(Clone)]
struct Audio<F> {
    channels: ChannelCount,
    data: Vec<F>,
}

impl<F: Float> Audio<F> {
    fn new(channels: u16, frames: usize, sample: impl Fn(usize, usize) -> f32) -> Audio<F> {
        let data = (0..usize::from(channels))
            .flat_map(|c| (0..frames).map(move |i| (c, i)))
            .map(|(c, i)| F::from_f32(sample(c, i)))
            .collect();
        Audio {
            channels: ChannelCount::from(channels),
            data,
        }
    }

    /// Output room, holding a value no case expects.
    fn unwritten(channels: u16, frames: usize) -> Audio<F> {
        Audio::new(channels, frames, |_, _| -1.0)
    }

    fn plane(&self, c: usize) -> &[F] {
        let frames = self.data.len() / self.channels.count();
        &self.data[c * frames..(c + 1) * frames]
    }
}

fn main_signal<F: Float>(channels: u16, frames: usize) -> Audio<F> {
    Audio::new(channels, frames, |c, i| (1000 * c + i) as f32)
}

fn aux_signal<F: Float>(frames: usize) -> Audio<F> {
    Audio::new(1, frames, |_, i| (5000 + i) as f32)
}

/// Runs one block on the calling thread, inside `assert_no_alloc`.
fn block_here<F: Float>(
    processor: &mut Processor<F>,
    frames: usize,
    time: Option<u64>,
    inputs: &[Audio<F>],
    outputs: &mut [Audio<F>],
) -> Result<(), ProcessError> {
    let ins: Vec<Planes<'_, F>> = inputs
        .iter()
        .map(|a| Planes::new(&a.data, a.channels).expect("planes"))
        .collect();
    let mut outs: Vec<PlanesMut<'_, F>> = outputs
        .iter_mut()
        .map(|a| PlanesMut::new(&mut a.data, a.channels).expect("planes"))
        .collect();
    let mut out = Output::new(&Capacity::default());
    let mut call = Process::<F>::new(Samples::new(frames))
        .audio_in(&ins)
        .audio_out(&mut outs);
    if let Some(time) = time {
        call = call.steady_time(Frame::new(time));
    }
    assert_no_alloc(|| processor.process(call, &mut out))
}

/// Runs one block on an audio thread.
fn block<F: Float>(
    processor: &mut Processor<F>,
    frames: usize,
    time: Option<u64>,
    inputs: &[Audio<F>],
    outputs: &mut [Audio<F>],
) -> Result<(), ProcessError> {
    on_audio_thread(|| block_here(processor, frames, time, inputs, outputs))
}

/// Runs `run` on another thread than the plugin's, as an audio callback does.
fn on_audio_thread<T: Send>(run: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| match scope.spawn(run).join() {
        Ok(value) => value,
        Err(panic) => std::panic::resume_unwind(panic),
    })
}

fn setup(layout: Layout) -> Setup {
    let block = MaxBlock::new(Samples::new(MAX_BLOCK)).expect("a block");
    Setup::new(SampleRate::HZ_44100, block, layout)
}

fn layout(ctx: &Ctx<'_>, aux: bool) -> Layout {
    Layout::new(
        &spec::ports(ctx.format),
        vec![Some(ChannelMap::STEREO), aux.then_some(ChannelMap::MONO)],
        vec![Some(ChannelMap::STEREO)],
    )
    .expect("one entry per audio port")
}

/// The witness scripted with `word` and activated for `F` with `layout`.
fn activated<F: Float>(ctx: &Ctx<'_>, word: u32, layout: Layout) -> (Controller, Processor<F>) {
    let mut plugin = load(ctx);
    configure(&mut plugin, word);
    plugin
        .activate::<F>(setup(layout))
        .unwrap_or_else(|e| panic!("the witness does not activate: {e:?}"))
}

fn end<F: Float>(controller: Controller, processor: Processor<F>) {
    controller
        .close(processor)
        .unwrap_or_else(|e| panic!("the witness does not close: {e:?}"));
}

fn records(saved: &Saved, kind: Kind) -> Vec<(u32, f64)> {
    saved.of(kind).map(|r| (r.id, r.value)).collect()
}

fn controller_records(controller: &mut Controller, kind: Kind) -> Vec<(u32, f64)> {
    records(&controller_transcripts(controller)[0], kind)
}

/// Both output channels are `main + aux + (c + 1)`, `aux` added when `aux` is.
fn assert_tagged<F: Float>(out: &Audio<F>, frames: usize, aux: bool) {
    for c in 0..out.channels.count() {
        let expected: Vec<f32> = (0..frames)
            .map(|i| {
                let aux = if aux { 5000 + i } else { 0 };
                (1000 * c + i + aux + c + 1) as f32
            })
            .collect();
        let found: Vec<f32> = out.plane(c).iter().map(|s| s.to_f32()).collect();
        assert_eq!(found, expected, "output channel {c}");
    }
}

/// Every active input reaches the plugin and its output comes back, in `F`, over two blocks.
fn hears_both<F: Float>(ctx: &Ctx<'_>) {
    let (controller, mut processor) = activated::<F>(ctx, 0, layout(ctx, true));
    for _ in 0..2 {
        let inputs = [main_signal::<F>(2, FRAMES), aux_signal::<F>(FRAMES)];
        let mut outputs = [Audio::unwritten(2, FRAMES)];
        block(&mut processor, FRAMES, None, &inputs, &mut outputs).expect("a block");
        assert_tagged(&outputs[0], FRAMES, true);
    }
    assert_eq!(processor.counts().blocks_lost, Losses::ZERO);
    end(controller, processor);
}

/// An aux input the layout leaves off takes no view, and the plugin is handed it as silence, flagged as such.
fn an_inactive_aux_input_is_silent(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = activated::<f32>(ctx, 0, layout(ctx, false));
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(&mut processor, FRAMES, None, &inputs, &mut outputs).expect("a block");
    assert_tagged(&outputs[0], FRAMES, false);
    assert_eq!(
        controller_records(&mut controller, Kind::BusSilence),
        [(0, 0.0), (1, spec::silent_input_mask(ctx.format))]
    );
    end(controller, processor);
}

/// An output the layout leaves off takes no view; the block runs and the plugin is handed the port.
fn an_inactive_output_takes_no_view(ctx: &Ctx<'_>) {
    let off = Layout::new(
        &spec::ports(ctx.format),
        vec![Some(ChannelMap::STEREO), None],
        vec![None],
    )
    .expect("one entry per audio port");
    let (mut controller, mut processor) = activated::<f32>(ctx, 0, off);
    block(
        &mut processor,
        FRAMES,
        None,
        &[main_signal(2, FRAMES)],
        &mut [],
    )
    .expect("a block");
    assert_eq!(
        controller_records(&mut controller, Kind::BusChannels),
        spec::block_ports(ctx.format)
    );
    end(controller, processor);
}

/// A layout that narrows the main ports to mono is what the blocks carry.
fn a_mono_layout_processes_mono(ctx: &Ctx<'_>) {
    let mono = Layout::new(
        &spec::ports(ctx.format),
        vec![Some(ChannelMap::MONO), None],
        vec![Some(ChannelMap::MONO)],
    )
    .expect("one entry per audio port");
    let (controller, mut processor) = activated::<f32>(ctx, 0, mono);
    let mut outputs = [Audio::unwritten(1, FRAMES)];
    block(
        &mut processor,
        FRAMES,
        None,
        &[main_signal(1, FRAMES)],
        &mut outputs,
    )
    .expect("a block");
    assert_tagged(&outputs[0], FRAMES, false);
    end(controller, processor);
}

/// Each block tells the plugin its frame count, the steady time when there is one, and every port's channels.
fn each_block_tells_its_frames_time_and_ports(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = activated::<f32>(ctx, 0, layout(ctx, true));
    for (frames, time) in [(64, None), (32, Some(48_000)), (16, Some(48_032))] {
        let inputs = [main_signal(2, frames), aux_signal(frames)];
        let mut outputs = [Audio::unwritten(2, frames)];
        block(&mut processor, frames, time, &inputs, &mut outputs).expect("a block");
    }
    assert_eq!(
        controller_records(&mut controller, Kind::Block),
        [(64, -1.0), (32, 48_000.0), (16, 48_032.0)]
    );
    let ports = controller_records(&mut controller, Kind::BusChannels);
    assert_eq!(ports, spec::block_ports(ctx.format).repeat(3));
    end(controller, processor);
}

/// Processing starts with the first block and once, not at activation.
fn processing_starts_with_the_first_block(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = activated::<f32>(ctx, 0, layout(ctx, false));
    assert_eq!(
        controller_records(&mut controller, Kind::StartProcessing),
        []
    );
    for _ in 0..3 {
        let mut outputs = [Audio::unwritten(2, FRAMES)];
        block(
            &mut processor,
            FRAMES,
            None,
            &[main_signal(2, FRAMES)],
            &mut outputs,
        )
        .expect("a block");
    }
    assert_eq!(
        controller_records(&mut controller, Kind::StartProcessing).len(),
        1
    );
    end(controller, processor);
}

/// A plugin that processed is stopped before it is deactivated.
fn deactivation_stops_processing(ctx: &Ctx<'_>) {
    let (controller, mut processor) = activated::<f32>(ctx, 0, layout(ctx, false));
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(
        &mut processor,
        FRAMES,
        None,
        &[main_signal(2, FRAMES)],
        &mut outputs,
    )
    .expect("a block");
    let mut plugin = controller
        .deactivate(processor)
        .unwrap_or_else(|e| panic!("deactivate: {e:?}"));
    let kinds: Vec<Kind> = transcripts(&mut plugin)[0]
        .records
        .iter()
        .map(|r| r.kind)
        .filter(|k| {
            matches!(
                k,
                Kind::StartProcessing | Kind::StopProcessing | Kind::Deactivate
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            Kind::StartProcessing,
            Kind::StopProcessing,
            Kind::Deactivate
        ]
    );
    crate::cases::close(plugin);
}

/// A block the plugin fails is an error with the binding's as its cause, and is counted; the next one runs.
fn a_failing_block_is_an_error_and_counted(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = activated::<f32>(ctx, 0, layout(ctx, false));
    configure_controller(&mut controller, spec::script::REFUSE_PROCESS);
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    for lost in 1..=2 {
        let error = block(&mut processor, FRAMES, None, &inputs, &mut outputs)
            .expect_err("the plugin fails the block");
        assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
        assert_eq!(error.reason(), "process: the block was not processed");
        assert!(std::error::Error::source(&error).is_some(), "{error:?}");
        assert_eq!(processor.counts().blocks_lost, Losses::refused(lost));
    }
    configure_controller(&mut controller, 0);
    block(&mut processor, FRAMES, None, &inputs, &mut outputs).expect("a block");
    assert_eq!(processor.counts().blocks_lost, Losses::refused(2));
    end(controller, processor);
}

/// A block longer than the activation's, with a view too few or too many, or a view of other channels, is
/// `InvalidInput`, counted, and never reaches the plugin.
fn a_block_that_does_not_fit_is_invalid_input(ctx: &Ctx<'_>) {
    let (mut controller, mut processor) = activated::<f32>(ctx, 0, layout(ctx, false));
    let long = MAX_BLOCK + 1;
    let cases: [Misfit; 4] = [
        (
            long,
            vec![main_signal(2, long)],
            vec![Audio::unwritten(2, long)],
        ),
        (FRAMES, vec![], vec![Audio::unwritten(2, FRAMES)]),
        (
            FRAMES,
            vec![main_signal(2, FRAMES)],
            vec![Audio::unwritten(2, FRAMES), Audio::unwritten(2, FRAMES)],
        ),
        (
            FRAMES,
            vec![main_signal(1, FRAMES)],
            vec![Audio::unwritten(2, FRAMES)],
        ),
    ];
    for (lost, (frames, inputs, mut outputs)) in (1..).zip(cases) {
        let error = block(&mut processor, frames, None, &inputs, &mut outputs)
            .expect_err("a block that does not fit");
        assert_eq!(
            error.kind(),
            ErrorKind::InvalidInput,
            "block {lost}: {error}"
        );
        assert!(error.reason().starts_with("process: "), "{error}");
        assert_eq!(processor.counts().blocks_lost, Losses::refused(lost));
    }
    assert_eq!(controller_records(&mut controller, Kind::Block), []);
    end(controller, processor);
}

/// A processor whose controller was dropped, which deactivated the plugin, is `Gone`.
fn a_processor_whose_controller_was_dropped_is_gone(ctx: &Ctx<'_>) {
    let (controller, mut processor) = activated::<f32>(ctx, 0, layout(ctx, false));
    drop(controller);
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    let error = block(
        &mut processor,
        FRAMES,
        None,
        &[main_signal(2, FRAMES)],
        &mut outputs,
    )
    .expect_err("the activation ended");
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    assert_eq!(processor.counts().blocks_lost, Losses::refused(1));
}

/// A block on the thread that loaded the plugin is refused as `MainThread`.
fn a_block_on_the_plugins_main_thread_is_refused(ctx: &Ctx<'_>) {
    let (controller, mut processor) = activated::<f32>(ctx, 0, layout(ctx, false));
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    let error = block_here(
        &mut processor,
        FRAMES,
        None,
        &[main_signal(2, FRAMES)],
        &mut outputs,
    )
    .expect_err("the main thread is not the audio thread");
    assert_eq!(error.kind(), ErrorKind::MainThread, "{error}");
    end(controller, processor);
}
