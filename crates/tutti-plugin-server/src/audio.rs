//! The audio thread of one active plugin: it takes each request from the activation's exchange,
//! runs it through the plugin and replies. It ends when the client drops its end of the exchange,
//! and gives the processor back.
//!
//! After the setup, what this thread does itself allocates nothing, locks nothing and waits only
//! for the next request. What it does between a request and its reply is in a `RealtimeScope`, by
//! which the allocator of the contract's server knows an allocation there.
//!
//! The audio thread of a plugin that renders offline has no real-time priority, no workgroup and no
//! scope: the plugin runs without a pause, and may block.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use arrayvec::ArrayVec;
use tutti_buffers::{ChannelCount, Float, Planes, PlanesMut};
use tutti_ipc_channel::OwnedHandle;
use tutti_ipc_exchange::{Layout as Slots, Responder};
use tutti_plugin_host::Processor;
use tutti_plugin_types::MAX_AUDIO_PORTS;
use tutti_plugin_types::ProcessError;
use tutti_plugin_types::block_stop::BlockStop;
use tutti_plugin_types::{Error, ErrorKind, Output, Process, ProcessStatus, Setup};
use tutti_plugin_types::{ParamChange, ProcessMode, PushErrorKind};
use tutti_plugin_wire::block::{self, Get, Head, Header, Put, Shape};
use tutti_rt_scope::RealtimeScope;

use crate::audio::gestures::Gestures;
use crate::audio::wakes::Wakes;
use crate::os::{CurrentWorkgroup, Membership, Waker};

mod gestures;
mod wakes;

/// What a front does when one of its connection's audio threads panics.
///
/// Each connection has one. It is called on that thread, as it unwinds: the processor is lost with
/// it, so the connection is to end.
pub(crate) type OnAudioPanic = Arc<dyn Fn() + Send + Sync>;

/// What the main thread and a plugin's audio thread tell each other. The audio thread's side
/// allocates, locks and waits for nothing.
pub(crate) struct AudioSignals {
    main_waker: Waker,
    on_audio_panic: OnAudioPanic,
    is_raised: AtomicBool,
    is_stopped: AtomicBool,
    /// Whether the audio thread is in a block, and is to stop after it.
    pub(crate) stop: BlockStop,
    /// The mark of the last values that have arrived in a request.
    received_mark: AtomicU64,
    /// The mark of the last values the processor has given the plugin, all that wait in it
    /// included.
    reached_mark: AtomicU64,
    /// The mark of the last values the main thread has given the processor, for a VST 3 plugin,
    /// whose blocks bring none; `u64::MAX` for another.
    given_mark: AtomicU64,
    /// When the block it is in began, in nanoseconds after `created_at`, or 0.
    block_start_nanos: AtomicU64,
    created_at: Instant,
}

impl AudioSignals {
    /// For the main thread, which `main_waker` wakes.
    pub(crate) fn new(main_waker: Waker, on_audio_panic: OnAudioPanic) -> AudioSignals {
        AudioSignals {
            main_waker,
            on_audio_panic,
            is_raised: AtomicBool::new(false),
            is_stopped: AtomicBool::new(false),
            stop: BlockStop::new(),
            received_mark: AtomicU64::new(0),
            reached_mark: AtomicU64::new(0),
            given_mark: AtomicU64::new(u64::MAX),
            block_start_nanos: AtomicU64::new(0),
            created_at: Instant::now(),
        }
    }

    /// For a trial that gives up on an answer. The raise is left as it is.
    #[cfg(all(target_os = "macos", feature = "in-app"))]
    pub(crate) fn describe(&self) -> String {
        format!(
            "raised and not attended to: {}, in a block for {:?}",
            self.is_raised.load(Ordering::Acquire),
            self.time_in_current_block(),
        )
    }

    /// Has the main thread attend to the plugin.
    ///
    /// No raise is missed: what the caller wrote for the main thread is written before the flag is
    /// stored with `Release`, and the thread is woken after that. The main thread clears the flag
    /// with `Acquire` before it reads, so it either reads what was written, or the store comes
    /// after its clear and it attends again.
    pub(crate) fn wake_main(&self) {
        self.is_raised.store(true, Ordering::Release);
        self.main_waker.wake();
    }

    pub(crate) fn take_raised(&self) -> bool {
        self.is_raised.swap(false, Ordering::Acquire)
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.is_stopped.load(Ordering::Acquire)
    }

    /// An activation begins.
    pub(crate) fn reset_for_activation(&self, is_asked_first: bool) {
        let given = if is_asked_first { 0 } else { u64::MAX };
        self.given_mark.store(given, Ordering::Release);
        self.is_stopped.store(false, Ordering::Release);
        self.stop.reset();
        self.received_mark.store(0, Ordering::Release);
        self.reached_mark.store(0, Ordering::Release);
    }

    /// The processor of a VST 3 plugin has every value up to `mark`.
    pub(crate) fn record_given_mark(&self, mark: u64) {
        if self.given_mark.load(Ordering::Relaxed) != u64::MAX {
            self.given_mark.fetch_max(mark, Ordering::Release);
        }
    }

    pub(crate) fn received_mark(&self) -> u64 {
        self.received_mark.load(Ordering::Acquire)
    }

    pub(crate) fn reached_mark(&self) -> u64 {
        self.reached_mark.load(Ordering::Acquire)
    }

    /// The plugin's time in a block counts from now.
    pub(crate) fn start_block_time(&self) {
        let began = u64::try_from(self.created_at.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.block_start_nanos
            .store(began.max(1), Ordering::Release);
    }

    /// No time in a block counts.
    pub(crate) fn stop_block_time(&self) {
        self.block_start_nanos.store(0, Ordering::Release);
    }

    /// How long the audio thread has been in the block it is in, if it is in one.
    pub(crate) fn time_in_current_block(&self) -> Option<Duration> {
        match self.block_start_nanos.load(Ordering::Acquire) {
            0 => None,
            began => Some(
                self.created_at
                    .elapsed()
                    .saturating_sub(Duration::from_nanos(began)),
            ),
        }
    }
}

/// The host's processor, of either width.
pub(crate) enum AnyProcessor {
    Single(Processor<f32>),
    Double(Processor<f64>),
}

/// A width of the two, to and from [`AnyProcessor`].
pub(crate) trait SampleWidth: Float {
    fn into_any(processor: Processor<Self>) -> AnyProcessor;
}

impl SampleWidth for f32 {
    fn into_any(processor: Processor<f32>) -> AnyProcessor {
        AnyProcessor::Single(processor)
    }
}

impl SampleWidth for f64 {
    fn into_any(processor: Processor<f64>) -> AnyProcessor {
        AnyProcessor::Double(processor)
    }
}

/// The server's end of an activation's exchange.
pub(crate) fn open_responder<F: Float>(
    handles: Vec<OwnedHandle>,
    setup: &Setup,
) -> Result<Responder, Error> {
    let failed = || {
        Error::new(
            ErrorKind::Io,
            "activate: the server did not get the blocks' memory",
        )
    };
    let shape = Shape::new::<F>(setup);
    let slots = Slots::new(shape.request_len(), shape.reply_len(), 2)
        .map_err(|e| failed().with_source(e))?;
    Responder::open_owned(handles, slots).map_err(|e| failed().with_source(e))
}

/// The running audio thread.
pub(crate) struct AudioThread {
    pub(crate) thread: JoinHandle<AnyProcessor>,
    /// Why it does not have real-time priority.
    pub(crate) realtime: Option<Error>,
}

/// How the OS is to schedule a thread that plays in real time.
struct RealtimeSchedule {
    /// How long the longest block lasts.
    period: Duration,
    /// The app's workgroup, for the thread to join.
    workgroup: CurrentWorkgroup,
}

/// Starts the thread, named `name`. The OS refusing it gives the processor back.
pub(crate) fn start_audio_thread<F: SampleWidth>(
    name: String,
    responder: Responder,
    processor: Processor<F>,
    setup: &Setup,
    params: usize,
    signal: Arc<AudioSignals>,
    workgroup: CurrentWorkgroup,
) -> Result<AudioThread, (Error, Option<Processor<F>>)> {
    let mut runner = BlockRunner::new(processor, setup, params);
    runner.is_offline = setup.mode == ProcessMode::Offline;
    runner.signal = Some(Arc::clone(&signal));
    let schedule = (setup.mode == ProcessMode::Realtime).then(|| RealtimeSchedule {
        period: block_duration(setup),
        workgroup,
    });
    let (runner_sender, runner_receiver) = mpsc::sync_channel::<BlockRunner<F>>(1);
    let (priority_sender, priority_receiver) = mpsc::sync_channel(1);
    let spawned = thread::Builder::new().name(name).spawn(move || {
        // Sent before the thread has anything to wait for.
        let runner = runner_receiver
            .recv()
            .expect("the processor is sent to the thread");
        run_audio_thread(runner, schedule, responder, &signal, &priority_sender)
    });
    let thread = match spawned {
        Ok(thread) => thread,
        Err(e) => {
            let error = Error::new(ErrorKind::Io, "activate: no audio thread").with_source(e);
            return Err((error, Some(runner.processor)));
        }
    };
    // The thread waits for it.
    let _ = runner_sender.send(runner);
    let realtime = priority_receiver.recv().unwrap_or(None);
    Ok(AudioThread { thread, realtime })
}

/// A processor and the room its blocks need.
struct BlockRunner<F: Float> {
    processor: Processor<F>,
    shape: Shape,
    request: Box<[u8]>,
    reply: Box<[u8]>,
    inputs: Box<[F]>,
    outputs: Box<[F]>,
    out: Output,
    gestures: Gestures,
    wakes: Wakes,
    /// The render waits for the values set before a block; a real-time one never does.
    is_offline: bool,
    signal: Option<Arc<AudioSignals>>,
}

/// How long an offline block waits for the main thread to have given what was set before it, before
/// it fails: more than a restore's wait for one. It is not counted in the client's limit on a
/// block.
const GIVEN_VALUES_TIMEOUT: Duration = Duration::from_secs(5);

impl<F: Float> BlockRunner<F> {
    fn new(processor: Processor<F>, setup: &Setup, params: usize) -> BlockRunner<F> {
        let shape = Shape::new::<F>(setup);
        let samples = |ports: &[usize]| {
            vec![F::SILENCE; ports.iter().sum::<usize>() * shape.max_block].into_boxed_slice()
        };
        BlockRunner {
            processor,
            request: vec![0; shape.request_len()].into_boxed_slice(),
            reply: vec![0; shape.reply_len()].into_boxed_slice(),
            inputs: samples(&shape.inputs),
            outputs: samples(&shape.outputs),
            out: Output::new(&setup.capacity),
            gestures: Gestures::new(params),
            wakes: Wakes::new(setup.sample_rate),
            is_offline: false,
            signal: None,
            shape,
        }
    }
}

/// Runs its function when it is dropped by a panic that unwinds past it.
struct OnPanic<F: Fn()>(F);

impl<F: Fn()> Drop for OnPanic<F> {
    fn drop(&mut self) {
        if thread::panicking() {
            (self.0)();
        }
    }
}

fn run_audio_thread<F: SampleWidth>(
    mut runner: BlockRunner<F>,
    schedule: Option<RealtimeSchedule>,
    mut responder: Responder,
    signal: &AudioSignals,
    priority_sender: &SyncSender<Option<Error>>,
) -> AnyProcessor {
    // The plugin's panics are caught where it is called. One of this thread's own loses the processor, and the front
    // is told of it.
    let _report_panic = OnPanic(|| (signal.on_audio_panic)());
    let is_realtime = schedule.is_some();
    let priority = schedule.as_ref().map(|s| crate::os::realtime(s.period));
    let (_priority, refused) = match priority.transpose() {
        Ok(priority) => (priority, None),
        Err(e) => (None, Some(priority_refused(e))),
    };
    // After the priority, which joining a workgroup takes on some systems.
    let mut membership = schedule.map(|s| Membership::new(s.workgroup));
    let _ = priority_sender.send(refused);
    loop {
        let received = match responder.recv_timeout(runner.wakes.wait(), &mut runner.request) {
            Ok(received) => received,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if runner.wakes.quiet() {
                    signal.wake_main();
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        signal.stop.begin_block();
        signal.start_block_time();
        if let Some(membership) = &mut membership {
            membership.update();
        }
        // What the plugin's Objective-C hands out unowned in a block is released with it.
        let wake = crate::os::pool(|| {
            let realtime = is_realtime.then(RealtimeScope::enter);
            let answer = runner.answer_block(received.len);
            // A client that is gone is found by the next receive.
            let _ = responder.reply(received.seq, &runner.reply[..answer.len]);
            let left = runner.processor.take_for_controller();
            let wake = runner.wakes.block(left, answer.has_gesture, answer.frames);
            drop(realtime);
            // After the block's notices have gone to the controller, which the main thread sends
            // ahead of the mark.
            // Both are stored, whether or not the first says the mark has gone further.
            let has_arrived_further = signal
                .received_mark
                .fetch_max(answer.received, Ordering::AcqRel)
                < answer.received;
            let has_reached_further = signal
                .reached_mark
                .fetch_max(answer.reached, Ordering::AcqRel)
                < answer.reached;
            wake || has_arrived_further || has_reached_further
        });
        signal.stop_block_time();
        // What a plugin raises itself runs its wake, in the block or later. A block with new values
        // wakes too, for their mark: an atomic alone while the main loop has a wake to take, else
        // one write that never blocks.
        if wake {
            signal.wake_main();
        }
        // After the reply, so that a block in progress when the stop was asked is answered.
        if signal.stop.end_block() {
            break;
        }
    }
    signal.is_stopped.store(true, Ordering::Release);
    signal.wake_main();
    F::into_any(runner.processor)
}

/// How long the longest block lasts: how often the app sends one of that length, and how soon it
/// needs the answer.
fn block_duration(setup: &Setup) -> Duration {
    Duration::from_secs_f64(setup.max_block.get() as f64 / setup.sample_rate.get())
}

/// What the activation's answer says of a refused ask for real-time priority.
fn priority_refused(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::new(ErrorKind::Refused, "activate: no real-time priority").with_source(e)
}

/// Reads a request's values and gives each, with its turn, to `set`.
fn apply_request_values(get: &mut Get<'_>, mut set: impl FnMut(ParamChange, u64)) -> Option<()> {
    for _ in 0..get.count()? {
        let (value, turn) = block::get_value(get)?;
        set(value, turn);
    }
    Some(())
}

/// Why a request failed.
enum BlockFailure {
    /// It could not be read.
    Request,
    /// The plugin's reset, block or flush failed.
    Plugin(ProcessError),
    /// The reset was refused.
    Reset(ProcessError),
    /// An offline block ran without a value set before it: the controller did not take it in time.
    ValuesNotTaken,
}

impl BlockFailure {
    /// What the reply says of it.
    fn reply(&self) -> ProcessError {
        match self {
            BlockFailure::Request => {
                ProcessError::new(ErrorKind::Malformed, "process: the request cannot be read")
            }
            BlockFailure::Plugin(error) => *error,
            BlockFailure::Reset(error) => {
                ProcessError::new(error.kind(), format_args!("reset: {}", error.reason()))
                    .with_source(error.source_text().unwrap_or_default())
            }
            BlockFailure::ValuesNotTaken => ProcessError::new(
                ErrorKind::TimedOut,
                "process: the plugin did not take a value set before the block in time",
            ),
        }
    }
}

/// What [`BlockRunner::answer_block`] did with a request.
struct BlockAnswer {
    /// The reply's length.
    len: usize,
    /// The frames it ran.
    frames: usize,
    /// A gesture began or ended in it.
    has_gesture: bool,
    /// The mark of the request's values, or 0 for a request that cannot be read.
    received: u64,
    /// The same once the processor has nothing waiting, or 0.
    reached: u64,
}

impl<F: Float> BlockRunner<F> {
    /// Runs the request of `len` bytes and writes its reply.
    fn answer_block(&mut self, len: usize) -> BlockAnswer {
        let mut mark = 0;
        let done = self.process_request(len, &mut mark);
        let (frames, status, failed) = match done {
            Ok((frames, status)) => (frames, status, None),
            Err(failed) => (0, None, Some(failed)),
        };
        // While a value waits for room, or a block failed with it, the plugin does not have all
        // that the mark stands for. A later request carries a mark at least as great.
        let reached = if self.processor.has_pending_values() {
            0
        } else {
            mark
        };
        let head = Head {
            failure: failed.as_ref().map(BlockFailure::reply),
            status,
            settled: !self.processor.has_pending_values(),
            mark: reached,
            counts: self.processor.counts(),
            lost: self.out.losses(),
        };
        let mut put = Put::new(&mut self.reply);
        head.put(&mut put);
        block::put_output(&mut put, &self.out);
        let gestures = &mut self.gestures;
        let mut has_gesture = false;
        self.processor.take_numbered_gestures(|id, number, open| {
            has_gesture = true;
            gestures.changed(id, number, open);
        });
        gestures.put(&mut put, self.shape.param_changes);
        let samples = self.shape.outputs.iter().sum::<usize>() * frames;
        // The outputs' planes lie one after the other, each of the block's frames.
        put.bytes(bytemuck::cast_slice(&self.outputs[..samples]));
        // The slots are sized for the activation's largest reply.
        BlockAnswer {
            len: put.written().unwrap_or(0),
            frames,
            has_gesture,
            received: mark,
            reached,
        }
    }

    /// Reads the request and runs it. Returns the frames of audio the reply carries, and what the
    /// plugin answered to a block.
    fn process_request(
        &mut self,
        len: usize,
        mark: &mut u64,
    ) -> Result<(usize, Option<ProcessStatus>), BlockFailure> {
        let BlockRunner {
            processor,
            shape,
            request,
            inputs,
            outputs,
            out,
            signal,
            is_offline,
            ..
        } = self;
        out.clear();
        let mut get = Get::new(&request[..len.min(request.len())]);
        let header = Header::get(&mut get).ok_or(BlockFailure::Request)?;
        apply_request_values(&mut get, |value, turn| {
            // Only the main thread can give the unit a value of some parameters, and the client has
            // asked it to. Another that the plugin does not take is counted by the processor. One
            // the plugin has something newer than is dropped there.
            if processor.accepts().check_change(value.id) == Err(PushErrorKind::NotAutomatable) {
                processor.mark_given_on_main_thread(value.id, turn);
            } else {
                let _ = processor.set_value_at(value, turn);
            }
        })
        .ok_or(BlockFailure::Request)?;
        // Read before the processor takes its values, so that the mark says no more than it has.
        let given = |signal: &Option<Arc<AudioSignals>>| match signal {
            Some(signal) => signal.given_mark.load(Ordering::Acquire),
            None => u64::MAX,
        };
        if *is_offline && given(signal) < header.mark {
            // The wait for the controller is not time the plugin takes, which the client limits.
            if let Some(signal) = signal {
                signal.stop_block_time();
            }
            let start = Instant::now();
            while given(signal) < header.mark && start.elapsed() < GIVEN_VALUES_TIMEOUT {
                thread::sleep(Duration::from_micros(50));
            }
            if let Some(signal) = signal {
                signal.start_block_time();
            }
        }
        let given_mark = given(signal);
        *mark = header.mark.min(given_mark);
        // The block runs all the same, so that its events reach the plugin, and says that it failed.
        let values_taken = match *is_offline && given_mark < header.mark {
            true => Err(BlockFailure::ValuesNotTaken),
            false => Ok(()),
        };
        if header.pushed_at > 0 {
            processor.pushed_at(header.pushed_at);
        }
        let reset = match header.reset {
            true => processor.reset().map_err(BlockFailure::Reset),
            false => Ok(()),
        };
        if header.end_notes {
            processor.end_notes();
        }
        // The processor counts what it refuses.
        for _ in 0..get.count().ok_or(BlockFailure::Request)? {
            let change = block::get_point(&mut get).ok_or(BlockFailure::Request)?;
            let _ = processor.push_param(change);
        }
        for _ in 0..get.count().ok_or(BlockFailure::Request)? {
            let modulation = block::get_modulation(&mut get).ok_or(BlockFailure::Request)?;
            let _ = processor.push_modulation(modulation);
        }
        for _ in 0..get.count().ok_or(BlockFailure::Request)? {
            let event = block::get_event(&mut get).ok_or(BlockFailure::Request)?;
            let _ = processor.push_event(event);
        }
        if header.flush {
            let flushed = processor.flush(out).map_err(BlockFailure::Plugin);
            return values_taken.and(reset).and(flushed).map(|()| (0, None));
        }
        let frames = usize::try_from(header.frames).map_err(|_| BlockFailure::Request)?;
        let audio = get.rest();
        if frames > shape.max_block || audio.len() != shape.audio_len(&shape.inputs, frames) {
            return Err(BlockFailure::Request);
        }
        let taken = audio.len() / size_of::<F>();
        bytemuck::cast_slice_mut::<F, u8>(&mut inputs[..taken]).copy_from_slice(audio);
        let given = shape.outputs.iter().sum::<usize>() * frames;

        let mut ins = ArrayVec::<Planes<'_, F>, MAX_AUDIO_PORTS>::new();
        let mut rest = &inputs[..taken];
        for &channels in &shape.inputs {
            let (port, after) = rest.split_at(channels * frames);
            rest = after;
            ins.try_push(
                Planes::new(port, channel_count(channels)?).map_err(|_| BlockFailure::Request)?,
            )
            .map_err(|_| BlockFailure::Request)?;
        }
        let mut outs = ArrayVec::<PlanesMut<'_, F>, MAX_AUDIO_PORTS>::new();
        let mut rest = &mut outputs[..given];
        for &channels in &shape.outputs {
            let (port, after) = rest.split_at_mut(channels * frames);
            rest = after;
            outs.try_push(
                PlanesMut::new(port, channel_count(channels)?)
                    .map_err(|_| BlockFailure::Request)?,
            )
            .map_err(|_| BlockFailure::Request)?;
        }
        let mut block = Process::new(tutti_units::Samples::new(frames))
            .audio_in(&ins)
            .audio_out(&mut outs);
        if let Some(time) = header.steady_time {
            block = block.steady_time(time);
        }
        if let Some(transport) = header.transport {
            block = block.transport(transport);
        }
        let processed = processor.process(block, out).map_err(BlockFailure::Plugin);
        values_taken
            .and(reset)
            .and(processed)
            .map(|status| (frames, Some(status)))
    }
}

fn channel_count(channels: usize) -> Result<ChannelCount, BlockFailure> {
    u32::try_from(channels)
        .ok()
        .and_then(|n| ChannelCount::try_from(n).ok())
        .ok_or(BlockFailure::Request)
}

#[cfg(test)]
mod tests;
