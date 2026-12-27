//! The cases of the audio path: `Processor::{process, reset}`. Every block runs inside `assert_no_alloc`, on a thread
//! that is not the plugin's, and the contract binary installs the allocator that aborts on an allocation or a free.
//!
//! The signals are whole numbers, exact in both widths: `main[c][i] = 1000c + i` and `aux[i] = 5000 + i`.

use std::hint::black_box;
use std::num::NonZeroU32;
use std::sync::Arc;

use crate::hosting::{Controller, Processor};
use assert_no_alloc::assert_no_alloc;
use flush_denormals::with_no_denormals;
use tutti_buffers::{ChannelCount, ChannelMap, Float, MaxBlock, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_plugin_host::{Output, Process};
use tutti_plugin_types::ProcessError;
use tutti_plugin_types::{
    Capacity, ErrorKind, Layout, Notice, ParamChange, ParamId, ProcessStatus, RestartReasons, Setup,
};
use tutti_shared_plugin::transcript::{Kind, Saved};
use tutti_units::{Frame, Losses, Normalized, SampleRate, Samples};

use crate::cases::{
    Case, CaseContext, configure, configure_controller, controller_transcripts, load, transcripts,
    trigger_controller,
};
use crate::spec::trigger;
use crate::{Format, spec};

/// The largest block of every case's activation.
const MAX_BLOCK: usize = 256;
/// The frames of an ordinary block.
const FRAMES: usize = 64;

/// The cases of the audio path.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        ("a_block_hears_the_main_and_aux_inputs", |context| {
            hears_both::<f32>(context);
        }),
        ("a_block_runs_in_f64", |context| hears_both::<f64>(context)),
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
            "an_output_the_plugin_does_not_write_is_silent",
            an_output_the_plugin_does_not_write_is_silent,
        ),
        (
            "delay_mode_delays_by_its_latency",
            delay_mode_delays_by_its_latency,
        ),
        (
            "each_block_tells_its_frames_time_and_ports",
            each_block_tells_its_frames_time_and_ports,
        ),
        (
            "processing_starts_with_the_first_block",
            processing_starts_with_the_first_block,
        ),
        (
            "reset_clears_the_plugins_audio",
            reset_clears_the_plugins_audio,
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
        (
            "a_reset_without_a_controller_is_gone",
            a_reset_without_a_controller_is_gone,
        ),
        (
            "a_reset_on_the_plugins_main_thread_is_refused",
            a_reset_on_the_plugins_main_thread_is_refused,
        ),
        ("output_lists_are_never_null", output_lists_are_never_null),
        ("denormals_are_flushed_in_a_block", denormals_are_flushed),
        (
            "every_point_a_plugin_writes_arrives",
            every_point_a_plugin_writes_arrives,
        ),
        (
            "what_does_not_fit_the_output_lists_is_counted",
            what_does_not_fit_the_output_lists_is_counted,
        ),
    ];
    if format == Format::Au {
        // An Audio Unit processes 32-bit samples alone, has no start or stop of processing and writes no parameters.
        // Apple names no thread that must not render.
        list.retain(|(name, _)| {
            !matches!(
                *name,
                "a_block_runs_in_f64"
                    | "a_block_on_the_plugins_main_thread_is_refused"
                    | "a_reset_on_the_plugins_main_thread_is_refused"
                    | "processing_starts_with_the_first_block"
                    | "deactivation_stops_processing"
                    | "every_point_a_plugin_writes_arrives"
                    | "what_does_not_fit_the_output_lists_is_counted"
            )
        });
        list.push(("f64_gives_the_plugin_back", f64_gives_the_plugin_back));
    }
    list.extend(audio_thread_calls(format));
    list.extend(refused_stop(format));
    list
}

/// VST 3's reset is a call the plugin can refuse; CLAP's answers nothing.
fn refused_stop(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        Format::Clap => vec![],
        Format::Vst3 => vec![(
            "a_reset_the_plugin_refuses_is_an_error",
            a_reset_the_plugin_refuses_is_an_error,
        )],
        // Apple's `reset` answers nothing; its render is what can fail.
        Format::Au => vec![(
            "an_invalidated_unit_is_gone_and_asks_for_a_reload",
            an_invalidated_unit_is_gone,
        )],
    }
}

/// The cases of a plugin that calls the host from a block, which only CLAP's `request_callback` can: VST 3 has no
/// component callback for the audio thread that runs the app's code.
fn audio_thread_calls(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        Format::Clap => vec![(
            "a_notify_function_that_panics_in_a_block_is_counted",
            a_notify_function_that_panics_in_a_block_is_counted,
        )],
        Format::Vst3 | Format::Au => vec![],
    }
}

/// An activation in 64-bit samples is refused, the plugin comes back and activates in 32-bit ones.
fn f64_gives_the_plugin_back(context: &CaseContext<'_>) {
    let plugin = load(context);
    let failed = plugin
        .activate::<f64>(setup(layout(context, false)))
        .expect_err("64-bit samples");
    let (plugin, error) = failed.into_parts();
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    let (controller, processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("activate: {e:?}"));
    end(controller, processor);
}

/// A unit whose render says it is invalidated is gone: the block fails and the app is told to load it again.
fn an_invalidated_unit_is_gone(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = crate::events::start(context, 0);
    trigger_controller(&mut controller, 0, trigger::INVALIDATE, None);
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    let error =
        self::block(&mut processor, FRAMES, None, &inputs, &mut outputs).expect_err("a dead unit");
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    let notices = controller.take_notices();
    assert!(
        notices.contains(&Notice::Restart(RestartReasons::RELOAD)),
        "{notices:?}"
    );
    end(controller, processor);
}

/// A block's frames, its input views and its output room.
type Misfit = (usize, Vec<Audio<f32>>, Vec<Audio<f32>>);

/// A port's planar samples.
#[derive(Clone)]
pub(crate) struct Audio<F> {
    channels: ChannelCount,
    data: Vec<F>,
}

impl<F: Float> Audio<F> {
    pub(crate) fn new(
        channels: u16,
        frames: usize,
        sample: impl Fn(usize, usize) -> f32,
    ) -> Audio<F> {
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
    pub(crate) fn unwritten(channels: u16, frames: usize) -> Audio<F> {
        Audio::new(channels, frames, |_, _| -1.0)
    }

    pub(crate) fn channels(&self) -> ChannelCount {
        self.channels
    }

    pub(crate) fn data(&self) -> &[F] {
        &self.data
    }

    pub(crate) fn data_mut(&mut self) -> &mut [F] {
        &mut self.data
    }

    pub(crate) fn plane(&self, c: usize) -> &[F] {
        let frames = self.data.len() / self.channels.count();
        &self.data[c * frames..(c + 1) * frames]
    }
}

pub(crate) fn main_signal<F: Float>(channels: u16, frames: usize) -> Audio<F> {
    Audio::new(channels, frames, |c, i| (1000 * c + i) as f32)
}

fn aux_signal<F: Float>(frames: usize) -> Audio<F> {
    Audio::new(1, frames, |_, i| (5000 + i) as f32)
}

/// Runs one block on the calling thread, inside `assert_no_alloc`.
pub(crate) fn block_here<F: Float>(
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
    assert_no_alloc(|| processor.process(call, &mut out)).map(drop)
}

/// Runs one block on an audio thread.
pub(crate) fn block<F: Float>(
    processor: &mut Processor<F>,
    frames: usize,
    time: Option<u64>,
    inputs: &[Audio<F>],
    outputs: &mut [Audio<F>],
) -> Result<(), ProcessError> {
    on_audio_thread(|| block_here(processor, frames, time, inputs, outputs))
}

/// Runs `run` on another thread than the plugin's, as an audio callback does.
pub(crate) fn on_audio_thread<T: Send>(run: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| match scope.spawn(run).join() {
        Ok(value) => value,
        Err(panic) => std::panic::resume_unwind(panic),
    })
}

/// One stereo block of the test signal on an audio thread, which must not fail.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn run_a_block(context: &CaseContext<'_>, processor: &mut Processor<f32>) {
    let inputs: Vec<Audio<f32>> = layout(context, false)
        .inputs()
        .iter()
        .flatten()
        .map(|_| main_signal(2, 64))
        .collect();
    let mut outputs = [Audio::unwritten(2, 64)];
    block(processor, 64, None, &inputs, &mut outputs)
        .unwrap_or_else(|e| panic!("the block fails: {e}"));
}

pub(crate) fn setup(layout: Layout) -> Setup {
    let block = MaxBlock::new(Samples::new(MAX_BLOCK)).expect("a block");
    Setup::new(SampleRate::HZ_44100, block, layout)
}

pub(crate) fn layout(context: &CaseContext<'_>, aux: bool) -> Layout {
    Layout::new(
        &spec::ports(context.format),
        vec![Some(ChannelMap::STEREO), aux.then_some(ChannelMap::MONO)],
        vec![Some(ChannelMap::STEREO)],
    )
    .expect("one entry per audio port")
}

/// The test plugin scripted with `word` and activated for `F` with `layout`.
fn activated<F: Float>(
    context: &CaseContext<'_>,
    word: u32,
    layout: Layout,
) -> (Controller, Processor<F>) {
    let mut plugin = load(context);
    configure(&mut plugin, word);
    plugin
        .activate::<F>(setup(layout))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"))
}

pub(crate) fn end<F: Float>(controller: Controller, processor: Processor<F>) {
    controller
        .close(processor)
        .unwrap_or_else(|e| panic!("the test plugin does not close: {e:?}"));
}

pub(crate) fn records(saved: &Saved, kind: Kind) -> Vec<(u32, f64)> {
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
fn hears_both<F: Float>(context: &CaseContext<'_>) {
    let (controller, mut processor) = activated::<F>(context, 0, layout(context, true));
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
fn an_inactive_aux_input_is_silent(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = activated::<f32>(context, 0, layout(context, false));
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(&mut processor, FRAMES, None, &inputs, &mut outputs).expect("a block");
    assert_tagged(&outputs[0], FRAMES, false);
    assert_eq!(
        controller_records(&mut controller, Kind::BusSilence),
        [(0, 0.0), (1, spec::silent_input_mask(context.format))]
    );
    end(controller, processor);
}

/// An output the layout leaves off takes no view; the block runs and the plugin is handed the port.
fn an_inactive_output_takes_no_view(context: &CaseContext<'_>) {
    let off = Layout::new(
        &spec::ports(context.format),
        vec![Some(ChannelMap::STEREO), None],
        vec![None],
    )
    .expect("one entry per audio port");
    let (mut controller, mut processor) = activated::<f32>(context, 0, off);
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
        spec::block_ports(context.format)
    );
    end(controller, processor);
}

/// A layout that narrows the main ports to mono is what the blocks carry.
fn a_mono_layout_processes_mono(context: &CaseContext<'_>) {
    let mono = Layout::new(
        &spec::ports(context.format),
        vec![Some(ChannelMap::MONO), None],
        vec![Some(ChannelMap::MONO)],
    )
    .expect("one entry per audio port");
    let (controller, mut processor) = activated::<f32>(context, 0, mono);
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

/// The samples a plugin leaves are zero, not what the buffer had.
fn an_output_the_plugin_does_not_write_is_silent(context: &CaseContext<'_>) {
    let (controller, mut processor) =
        activated::<f32>(context, spec::script::SILENT, layout(context, false));
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(
        &mut processor,
        FRAMES,
        None,
        &[main_signal(2, FRAMES)],
        &mut outputs,
    )
    .expect("a block");
    assert_eq!(outputs[0].data(), [0.0; 2 * FRAMES]);
    end(controller, processor);
}

/// The activation reports the plugin's 137 frames, and the frame `i` of the output of `Delay` is the input's frame
/// `i - latency` by that report, across blocks.
fn delay_mode_delays_by_its_latency(context: &CaseContext<'_>) {
    const BLOCK: usize = 100;
    let (controller, mut processor) =
        activated::<f32>(context, spec::script::DELAY, layout(context, false));
    let whole = main_signal::<f32>(2, 2 * BLOCK);
    let mut got: [Vec<f32>; 2] = Default::default();
    for n in 0..2 {
        let input = Audio::new(2, BLOCK, |c, i| (1000 * c + n * BLOCK + i) as f32);
        let mut outputs = [Audio::unwritten(2, BLOCK)];
        block(&mut processor, BLOCK, None, &[input], &mut outputs).expect("a block");
        for (c, got) in got.iter_mut().enumerate() {
            got.extend_from_slice(outputs[0].plane(c));
        }
    }
    let latency = controller.activation().latency().get();
    assert_eq!(latency, Samples::new(spec::LATENCY as usize));
    let latency = latency.get();
    for (c, got) in got.iter().enumerate() {
        let mut expected = vec![0.0; latency];
        expected.extend_from_slice(&whole.plane(c)[..2 * BLOCK - latency]);
        assert_eq!(got, &expected, "output channel {c}");
    }
    end(controller, processor);
}

/// Each block tells the plugin its frame count, the steady time when there is one, and every port's channels.
fn each_block_tells_its_frames_time_and_ports(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = activated::<f32>(context, 0, layout(context, true));
    for (frames, time) in [(64, None), (32, Some(48_000)), (16, Some(48_032))] {
        let inputs = [main_signal(2, frames), aux_signal(frames)];
        let mut outputs = [Audio::unwritten(2, frames)];
        block(&mut processor, frames, time, &inputs, &mut outputs).expect("a block");
    }
    // An Audio Unit is always given a sample time: the host's own count where the app gives none.
    let untimed = match context.format {
        Format::Clap | Format::Vst3 => -1.0,
        Format::Au => 0.0,
    };
    assert_eq!(
        controller_records(&mut controller, Kind::Block),
        [(64, untimed), (32, 48_000.0), (16, 48_032.0)]
    );
    let ports = controller_records(&mut controller, Kind::BusChannels);
    assert_eq!(ports, spec::block_ports(context.format).repeat(3));
    end(controller, processor);
}

/// Processing starts with the first block and once, not at activation.
fn processing_starts_with_the_first_block(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = activated::<f32>(context, 0, layout(context, false));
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

/// After a reset the plugin holds none of the audio before it, and it was told to clear.
fn reset_clears_the_plugins_audio(context: &CaseContext<'_>) {
    const BLOCK: usize = 100;
    let (mut controller, mut processor) =
        activated::<f32>(context, spec::script::DELAY, layout(context, false));
    let run = |processor: &mut Processor<f32>| {
        let mut outputs = [Audio::unwritten(2, BLOCK)];
        block(
            processor,
            BLOCK,
            None,
            &[main_signal(2, BLOCK)],
            &mut outputs,
        )
        .expect("a block");
        outputs
    };
    run(&mut processor);
    let before = controller_transcripts(&mut controller)[0].records.len();
    on_audio_thread(|| assert_no_alloc(|| processor.reset())).expect("a reset");
    let outputs = run(&mut processor);
    // Without the reset, frames 37..100 of this block would be the first block's frames 0..63.
    assert_eq!(outputs[0].data, vec![0.0; 2 * BLOCK]);
    let after = controller_transcripts(&mut controller).swap_remove(0);
    let seen: Vec<Kind> = after.records[before..]
        .iter()
        .map(|r| r.kind)
        .filter(|kind| spec::reset_records(context.format).contains(kind))
        .collect();
    assert_eq!(seen, spec::reset_records(context.format));
    end(controller, processor);
}

/// A reset of a processor whose controller was dropped says that it did nothing.
fn a_reset_without_a_controller_is_gone(context: &CaseContext<'_>) {
    let (controller, mut processor) = activated::<f32>(context, 0, layout(context, false));
    drop(controller);
    let error = on_audio_thread(|| assert_no_alloc(|| processor.reset()))
        .expect_err("the activation ended");
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    assert!(error.reason().starts_with("reset: "), "{error}");
    assert_eq!(processor.counts().blocks_lost, Losses::ZERO);
}

/// A reset on the thread that loaded the plugin is refused and the plugin is not told.
fn a_reset_on_the_plugins_main_thread_is_refused(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = activated::<f32>(context, 0, layout(context, false));
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(
        &mut processor,
        FRAMES,
        None,
        &[main_signal(2, FRAMES)],
        &mut outputs,
    )
    .expect("a block");
    let before = controller_transcripts(&mut controller)[0].records.len();
    let error = assert_no_alloc(|| processor.reset()).expect_err("not the audio thread");
    assert_eq!(error.kind(), ErrorKind::WrongThread, "{error}");
    assert!(error.reason().starts_with("reset: "), "{error}");
    let cause = error.source_text().expect("what to do");
    assert!(cause.contains("on another"), "{cause}");
    let after = controller_transcripts(&mut controller).swap_remove(0);
    let told = after.records[before..]
        .iter()
        .filter(|r| spec::reset_records(context.format).contains(&r.kind))
        .count();
    assert_eq!(told, 0, "the plugin was told");
    end(controller, processor);
}

/// A plugin that will not stop processing was not reset, and the reset says so.
fn a_reset_the_plugin_refuses_is_an_error(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = activated::<f32>(context, 0, layout(context, false));
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(
        &mut processor,
        FRAMES,
        None,
        &[main_signal(2, FRAMES)],
        &mut outputs,
    )
    .expect("a block");
    configure_controller(&mut controller, spec::script::REFUSE_PROCESS);
    let error = on_audio_thread(|| assert_no_alloc(|| processor.reset()))
        .expect_err("the plugin refuses to stop");
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert_eq!(
        error.reason(),
        "reset: processing did not stop and start again"
    );
    assert!(std::error::Error::source(&error).is_some(), "{error:?}");
    configure_controller(&mut controller, 0);
    on_audio_thread(|| assert_no_alloc(|| processor.reset())).expect("a reset");
    end(controller, processor);
}

/// A plugin that processed is stopped before it is deactivated.
fn deactivation_stops_processing(context: &CaseContext<'_>) {
    let (controller, mut processor) = activated::<f32>(context, 0, layout(context, false));
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(
        &mut processor,
        FRAMES,
        None,
        &[main_signal(2, FRAMES)],
        &mut outputs,
    )
    .expect("a block");
    let mut plugin = crate::cases::deactivate(controller, processor);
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
fn a_failing_block_is_an_error_and_counted(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = activated::<f32>(context, 0, layout(context, false));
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
fn a_block_that_does_not_fit_is_invalid_input(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = activated::<f32>(context, 0, layout(context, false));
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
fn a_processor_whose_controller_was_dropped_is_gone(context: &CaseContext<'_>) {
    let (controller, mut processor) = activated::<f32>(context, 0, layout(context, false));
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

/// A block on the thread that loaded the plugin is refused as `WrongThread`.
fn a_block_on_the_plugins_main_thread_is_refused(context: &CaseContext<'_>) {
    let (controller, mut processor) = activated::<f32>(context, 0, layout(context, false));
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    let error = block_here(
        &mut processor,
        FRAMES,
        None,
        &[main_signal(2, FRAMES)],
        &mut outputs,
    )
    .expect_err("the main thread is not the audio thread");
    assert_eq!(error.kind(), ErrorKind::WrongThread, "{error}");
    end(controller, processor);
}

/// The plugin is given an output list for events and one for parameter changes in every block.
fn output_lists_are_never_null(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = activated::<f32>(context, 0, layout(context, false));
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    block(
        &mut processor,
        FRAMES,
        None,
        &[main_signal(2, FRAMES)],
        &mut outputs,
    )
    .expect("a block");
    assert_eq!(
        controller_records(&mut controller, Kind::OutputLists),
        [(0, 1.0)]
    );
    end(controller, processor);
}

/// Half of the smallest normal number is subnormal: the plugin gives zero inside a block whatever the caller's mode
/// is, and the caller's mode is as it was after.
fn denormals_are_flushed(context: &CaseContext<'_>) {
    denormals::<f32>(context, f32::MIN_POSITIVE);
    // An Audio Unit processes 32-bit samples alone.
    if context.format != Format::Au {
        denormals::<f64>(context, f64::MIN_POSITIVE);
    }
}

fn denormals<F: Float + PartialEq + std::fmt::Debug>(context: &CaseContext<'_>, tiny: F) {
    let (controller, mut processor) =
        activated::<F>(context, spec::script::HALVE, layout(context, false));
    let input = Audio {
        channels: ChannelCount::STEREO,
        data: vec![tiny; 2 * FRAMES],
    };
    let halved = || black_box(tiny) * black_box(F::from_f32(0.5));
    let zero = F::from_f32(0.0);
    on_audio_thread(|| {
        for caller_flushes in [false, true] {
            let mut run = || {
                let mut outputs = [Audio::unwritten(2, FRAMES)];
                block_here(
                    &mut processor,
                    FRAMES,
                    None,
                    std::slice::from_ref(&input),
                    &mut outputs,
                )
                .expect("a block");
                assert_eq!(outputs[0].data, vec![zero; 2 * FRAMES], "{caller_flushes}");
                // The caller's own mode, after the block: flushing only when the caller set it.
                assert_eq!(halved() == zero, caller_flushes, "the caller's mode");
            };
            if caller_flushes {
                with_no_denormals(run);
            } else {
                run();
            }
        }
    });
    end(controller, processor);
}

/// The test plugin writes `Gain`'s default at offsets 0, 1 and 2 of a block: each change arrives with its offset, the
/// lists are the last block's alone, and nothing is lost.
fn every_point_a_plugin_writes_arrives(context: &CaseContext<'_>) {
    let (controller, mut processor) =
        activated::<f32>(context, spec::script::EMIT_OUTPUT, layout(context, false));
    let mut out = Output::new(&Capacity::default());
    let inputs = [main_signal(2, FRAMES)];
    // `-6` dB of `-12..=0`.
    let change_at = |at| {
        let change = ParamChange {
            id: ParamId::new(spec::id::GAIN),
            value: Normalized::clamped(0.5),
        };
        Timed::new(Samples::new(at), change)
    };
    for _ in 0..2 {
        let mut outputs = [Audio::unwritten(2, FRAMES)];
        on_audio_thread(|| run_block(&mut processor, &mut out, &inputs, &mut outputs))
            .expect("a block");
        assert_eq!(out.params(), [change_at(0), change_at(1), change_at(2)]);
        assert_eq!(out.events().len(), 0);
        assert_eq!(out.losses(), Losses::ZERO);
    }
    assert_eq!(processor.counts().output_lost, Losses::ZERO);
    end(controller, processor);
}

/// What the activation's lists have no room for is the processor's count; what they took and the output has no room
/// for is the output's.
fn what_does_not_fit_the_output_lists_is_counted(context: &CaseContext<'_>) {
    let mut plugin = load(context);
    configure(&mut plugin, spec::script::EMIT_OUTPUT);
    let mut narrow = setup(layout(context, false));
    narrow.capacity.param_changes = NonZeroU32::MIN;
    narrow.capacity.out_events = NonZeroU32::MIN;
    narrow.capacity.out_param_changes = NonZeroU32::MIN;
    let capacity = narrow.capacity;
    let (controller, mut processor) = plugin
        .activate::<f32>(narrow)
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    let mut out = Output::new(&capacity);
    let inputs = [main_signal(2, FRAMES)];
    let mut outputs = [Audio::unwritten(2, FRAMES)];
    on_audio_thread(|| run_block(&mut processor, &mut out, &inputs, &mut outputs))
        .expect("a block");
    let (lost, refused) = spec::narrow_output(context.format);
    assert_eq!(out.params().len(), 1);
    assert_eq!(out.losses(), Losses::lost(lost));
    assert_eq!(processor.counts().output_lost, Losses::refused(refused));
    end(controller, processor);
}

/// A wake that panics when a block raises it is caught and counted; the block and the next one run.
fn a_notify_function_that_panics_in_a_block_is_counted(context: &CaseContext<'_>) {
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| panic!("a wake that panics"));
    let id = spec::plugin_id(context.format);
    let mut plugin = crate::cases::try_load(
        context,
        context.plugin_files.file(context.format),
        &id,
        Some(wake),
    )
    .unwrap_or_else(|e| panic!("the test plugin does not load: {e}"));
    configure(&mut plugin, spec::script::CALL_HOST);
    let (controller, mut processor) = plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"));
    assert_eq!(processor.counts().panics, 0);
    let inputs = [main_signal::<f32>(2, FRAMES)];
    // The second block asks too, and the binding raises the wake once until the main thread has served it.
    for _ in 0..2 {
        let mut outputs = [Audio::unwritten(2, FRAMES)];
        // Outside `assert_no_alloc`: a panic allocates, and it is the app's.
        on_audio_thread(|| {
            let ins = [Planes::new(&inputs[0].data, inputs[0].channels).expect("planes")];
            let mut outs =
                [PlanesMut::new(&mut outputs[0].data, outputs[0].channels).expect("planes")];
            let call = Process::<f32>::new(Samples::new(FRAMES))
                .audio_in(&ins)
                .audio_out(&mut outs);
            processor.process(call, &mut Output::new(&Capacity::default()))
        })
        .expect("a block");
        assert_tagged(&outputs[0], FRAMES, false);
        assert_eq!(processor.counts().panics, 1);
    }
    end(controller, processor);
}

/// One block of [`FRAMES`] stereo frames into `out`, inside `assert_no_alloc`.
pub(crate) fn run_block(
    processor: &mut Processor<f32>,
    out: &mut Output,
    inputs: &[Audio<f32>; 1],
    outputs: &mut [Audio<f32>; 1],
) -> Result<ProcessStatus, ProcessError> {
    let ins = [Planes::new(&inputs[0].data, inputs[0].channels).expect("planes")];
    let mut outs = [PlanesMut::new(&mut outputs[0].data, outputs[0].channels).expect("planes")];
    let call = Process::<f32>::new(Samples::new(FRAMES))
        .audio_in(&ins)
        .audio_out(&mut outs);
    assert_no_alloc(|| processor.process(call, out))
}
