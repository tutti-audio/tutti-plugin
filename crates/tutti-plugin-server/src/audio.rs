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
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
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
use tutti_plugin_types::{Error, ErrorKind, Output, Process, ProcessStatus, Setup};
use tutti_plugin_types::{ParamChange, ProcessMode, PushErrorKind};
use tutti_plugin_wire::block::{self, Get, Head, Header, Put, Shape};
use tutti_rt_scope::RealtimeScope;

use crate::audio::gestures::Gestures;
use crate::audio::wakes::Wakes;
use crate::os::{CurrentWorkgroup, Membership, Waker};

mod gestures;
mod wakes;

/// What the main thread and a plugin's audio thread tell each other. The audio thread's side
/// allocates, locks and waits for nothing.
pub(crate) struct Signal {
    main: Waker,
    raised: AtomicBool,
    /// A request is being run.
    in_block: AtomicBool,
    stopped: AtomicBool,
    /// The restores the main thread has run in this activation.
    restores: AtomicU32,
    /// The mark of the last values the processor has been given.
    reached: AtomicU64,
    /// When the block it is in began, in nanoseconds after `started`, or 0.
    block_began: AtomicU64,
    started: Instant,
}

impl Signal {
    /// For the main thread, which `main` wakes.
    pub(crate) fn new(main: Waker) -> Signal {
        Signal {
            main,
            raised: AtomicBool::new(false),
            in_block: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            restores: AtomicU32::new(0),
            reached: AtomicU64::new(0),
            block_began: AtomicU64::new(0),
            started: Instant::now(),
        }
    }

    /// Has the main thread attend to the plugin.
    ///
    /// No raise is missed: what the caller wrote for the main thread is written before the flag is
    /// stored with `Release`, and the thread is woken after that. The main thread clears the flag
    /// with `Acquire` before it reads, so it either reads what was written, or the store comes
    /// after its clear and it attends again.
    pub(crate) fn raise(&self) {
        self.raised.store(true, Ordering::Release);
        self.main.wake();
    }

    pub(crate) fn take(&self) -> bool {
        self.raised.swap(false, Ordering::Acquire)
    }

    pub(crate) fn in_block(&self) -> bool {
        self.in_block.load(Ordering::SeqCst)
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    pub(crate) fn restoring(&self) {
        self.restores.fetch_add(1, Ordering::AcqRel);
    }

    /// An activation begins.
    pub(crate) fn begin(&self) {
        self.stopped.store(false, Ordering::Release);
        self.restores.store(0, Ordering::Release);
        self.reached.store(0, Ordering::Release);
    }

    pub(crate) fn reached(&self) -> u64 {
        self.reached.load(Ordering::Acquire)
    }

    /// How long the audio thread has been in the block it is in, if it is in one.
    pub(crate) fn blocked_for(&self) -> Option<Duration> {
        match self.block_began.load(Ordering::Acquire) {
            0 => None,
            began => Some(
                self.started
                    .elapsed()
                    .saturating_sub(Duration::from_nanos(began)),
            ),
        }
    }
}

/// The host's processor, of either width.
pub(crate) enum Either {
    Single(Processor<f32>),
    Double(Processor<f64>),
}

/// A width of the two, to and from [`Either`].
pub(crate) trait Width: Float {
    fn either(processor: Processor<Self>) -> Either;
}

impl Width for f32 {
    fn either(processor: Processor<f32>) -> Either {
        Either::Single(processor)
    }
}

impl Width for f64 {
    fn either(processor: Processor<f64>) -> Either {
        Either::Double(processor)
    }
}

/// The server's end of an activation's exchange.
pub(crate) fn open<F: Float>(handles: Vec<OwnedHandle>, setup: &Setup) -> Result<Responder, Error> {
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
pub(crate) struct Running {
    pub(crate) thread: JoinHandle<Either>,
    /// Why it does not have real-time priority.
    pub(crate) realtime: Option<Error>,
}

/// How the OS is to schedule a thread that plays in real time.
struct Schedule {
    /// How long the longest block lasts.
    period: Duration,
    /// The app's workgroup, for the thread to join.
    workgroup: CurrentWorkgroup,
}

/// Starts the thread, named `name`. The OS refusing it gives the processor back.
pub(crate) fn start<F: Width>(
    name: String,
    responder: Responder,
    processor: Processor<F>,
    setup: &Setup,
    params: usize,
    signal: Arc<Signal>,
    workgroup: CurrentWorkgroup,
) -> Result<Running, (Error, Option<Processor<F>>)> {
    let runner = BlockRunner::new(processor, setup, params);
    let schedule = (setup.mode == ProcessMode::Realtime).then(|| Schedule {
        period: block_time(setup),
        workgroup,
    });
    let (give, taken) = mpsc::sync_channel::<BlockRunner<F>>(1);
    let (report, priority) = mpsc::sync_channel(1);
    let spawned = thread::Builder::new().name(name).spawn(move || {
        // Sent before the thread has anything to wait for.
        let runner = taken.recv().expect("the processor is sent to the thread");
        run(runner, schedule, responder, &signal, &report)
    });
    let thread = match spawned {
        Ok(thread) => thread,
        Err(e) => {
            let error = Error::new(ErrorKind::Io, "activate: no audio thread").with_source(e);
            return Err((error, Some(runner.processor)));
        }
    };
    // The thread waits for it.
    let _ = give.send(runner);
    let realtime = priority.recv().unwrap_or(None);
    Ok(Running { thread, realtime })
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
}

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

fn run<F: Width>(
    mut runner: BlockRunner<F>,
    schedule: Option<Schedule>,
    mut responder: Responder,
    signal: &Signal,
    report: &SyncSender<Option<Error>>,
) -> Either {
    // The plugin's panics are caught where it is called. One of this thread's own would leave the main thread waiting
    // for the processor for ever, and the app for its answers, so it ends the process.
    let _ends = OnPanic(|| crate::os::exit_now(1));
    let is_realtime = schedule.is_some();
    let priority = schedule.as_ref().map(|s| crate::os::realtime(s.period));
    let (_priority, refused) = match priority.transpose() {
        Ok(priority) => (priority, None),
        Err(e) => (None, Some(refusal(e))),
    };
    // After the priority, which joining a workgroup takes on some systems.
    let mut membership = schedule.map(|s| Membership::new(s.workgroup));
    let _ = report.send(refused);
    loop {
        let received = match responder.recv_timeout(runner.wakes.wait(), &mut runner.request) {
            Ok(received) => received,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if runner.wakes.quiet() {
                    signal.raise();
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        signal.in_block.store(true, Ordering::SeqCst);
        let began = u64::try_from(signal.started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        signal.block_began.store(began.max(1), Ordering::Release);
        if let Some(membership) = &mut membership {
            membership.update();
        }
        // What the plugin's Objective-C hands out unowned in a block is released with it.
        let wake = crate::os::pool(|| {
            let realtime = is_realtime.then(RealtimeScope::enter);
            let answer = runner.answer(received.len, signal.restores.load(Ordering::Acquire));
            // A client that is gone is found by the next receive.
            let _ = responder.reply(received.seq, &runner.reply[..answer.len]);
            let left = runner.processor.take_for_controller();
            let wake = runner.wakes.block(left, answer.gesture, answer.frames);
            drop(realtime);
            // After the block's notices have gone to the controller, which the main thread sends
            // ahead of the mark.
            let is_further = signal.reached.fetch_max(answer.mark, Ordering::AcqRel) < answer.mark;
            wake || is_further
        });
        signal.block_began.store(0, Ordering::Release);
        signal.in_block.store(false, Ordering::SeqCst);
        // What a plugin raises itself runs its wake, in the block or later. A block with new values
        // wakes too, for their mark: an atomic alone while the main loop has a wake to take, else
        // one write that never blocks.
        if wake {
            signal.raise();
        }
    }
    signal.stopped.store(true, Ordering::Release);
    signal.raise();
    F::either(runner.processor)
}

/// How long the longest block lasts: how often the app sends one of that length, and how soon it
/// needs the answer.
fn block_time(setup: &Setup) -> Duration {
    Duration::from_secs_f64(setup.max_block.get() as f64 / setup.sample_rate.get())
}

/// What the activation's answer says of a refused ask for real-time priority.
fn refusal(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::new(ErrorKind::Refused, "activate: no real-time priority").with_source(e)
}

/// Reads a request's values and gives each to `set`. Ones the client took before a restore that has
/// run since are what the state replaced, and are given to nobody.
fn values(
    get: &mut Get<'_>,
    header: &Header,
    restores: u32,
    mut set: impl FnMut(ParamChange),
) -> Option<()> {
    let current = header.restores >= restores;
    for _ in 0..get.count()? {
        let value = block::get_value(get)?;
        if current {
            set(value);
        }
    }
    Some(())
}

/// Why a request failed.
enum Failed {
    /// It could not be read.
    Request,
    /// The plugin's reset, block or flush failed.
    Plugin(ProcessError),
    /// The reset was refused.
    Reset(ProcessError),
}

impl Failed {
    /// What the reply says of it.
    fn reply(&self) -> ProcessError {
        match self {
            Failed::Request => {
                ProcessError::new(ErrorKind::Malformed, "process: the request cannot be read")
            }
            Failed::Plugin(error) => *error,
            Failed::Reset(error) => {
                ProcessError::new(error.kind(), format_args!("reset: {}", error.reason()))
                    .with_source(error.source_text().unwrap_or_default())
            }
        }
    }
}

/// What [`BlockRunner::answer`] did with a request.
struct Answered {
    /// The reply's length.
    len: usize,
    /// The frames it ran.
    frames: usize,
    /// A gesture began or ended in it.
    gesture: bool,
    /// The mark of the request's values, once the processor has them.
    mark: u64,
}

impl<F: Float> BlockRunner<F> {
    /// Runs the request of `len` bytes and writes its reply.
    fn answer(&mut self, len: usize, restores: u32) -> Answered {
        let mut mark = 0;
        let done = self.run(len, restores, &mut mark);
        let (frames, status, failed) = match done {
            Ok((frames, status)) => (frames, status, None),
            Err(failed) => (0, None, Some(failed)),
        };
        let head = Head {
            failure: failed.as_ref().map(Failed::reply),
            status,
            settled: !self.processor.has_pending_values(),
            counts: self.processor.counts(),
            lost: self.out.losses(),
        };
        let mut put = Put::new(&mut self.reply);
        head.put(&mut put);
        block::put_output(&mut put, &self.out);
        let gestures = &mut self.gestures;
        let mut gesture = false;
        self.processor.take_gestures(|id, open| {
            gesture = true;
            gestures.changed(id, open);
        });
        gestures.put(&mut put, self.shape.param_changes);
        let samples = self.shape.outputs.iter().sum::<usize>() * frames;
        // The outputs' planes lie one after the other, each of the block's frames.
        put.bytes(bytemuck::cast_slice(&self.outputs[..samples]));
        // The slots are sized for the activation's largest reply.
        Answered {
            len: put.written().unwrap_or(0),
            frames,
            gesture,
            mark,
        }
    }

    /// Reads the request and runs it. Returns the frames of audio the reply carries, and what the
    /// plugin answered to a block.
    fn run(
        &mut self,
        len: usize,
        restores: u32,
        mark: &mut u64,
    ) -> Result<(usize, Option<ProcessStatus>), Failed> {
        let BlockRunner {
            processor,
            shape,
            request,
            inputs,
            outputs,
            out,
            ..
        } = self;
        out.clear();
        let mut get = Get::new(&request[..len.min(request.len())]);
        let header = Header::get(&mut get).ok_or(Failed::Request)?;
        values(&mut get, &header, restores, |value| {
            // The unit already has a value that only its main thread can give it. Another that the plugin does not take
            // is counted by the processor.
            if processor.accepts().check_change(value.id) != Err(PushErrorKind::NotAutomatable) {
                let _ = processor.set_value(value);
            }
        })
        .ok_or(Failed::Request)?;
        *mark = header.mark;
        let reset = match header.reset {
            true => processor.reset().map_err(Failed::Reset),
            false => Ok(()),
        };
        // The processor counts what it refuses.
        for _ in 0..get.count().ok_or(Failed::Request)? {
            let change = block::get_point(&mut get).ok_or(Failed::Request)?;
            let _ = processor.push_param(change);
        }
        for _ in 0..get.count().ok_or(Failed::Request)? {
            let modulation = block::get_modulation(&mut get).ok_or(Failed::Request)?;
            let _ = processor.push_modulation(modulation);
        }
        for _ in 0..get.count().ok_or(Failed::Request)? {
            let event = block::get_event(&mut get).ok_or(Failed::Request)?;
            let _ = processor.push_event(event);
        }
        if header.flush {
            let flushed = processor.flush(out).map_err(Failed::Plugin);
            return reset.and(flushed).map(|()| (0, None));
        }
        let frames = usize::try_from(header.frames).map_err(|_| Failed::Request)?;
        let audio = get.rest();
        if frames > shape.max_block || audio.len() != shape.audio_len(&shape.inputs, frames) {
            return Err(Failed::Request);
        }
        let taken = audio.len() / size_of::<F>();
        bytemuck::cast_slice_mut::<F, u8>(&mut inputs[..taken]).copy_from_slice(audio);
        let given = shape.outputs.iter().sum::<usize>() * frames;

        let mut ins = ArrayVec::<Planes<'_, F>, MAX_AUDIO_PORTS>::new();
        let mut rest = &inputs[..taken];
        for &channels in &shape.inputs {
            let (port, after) = rest.split_at(channels * frames);
            rest = after;
            ins.try_push(Planes::new(port, count(channels)?).map_err(|_| Failed::Request)?)
                .map_err(|_| Failed::Request)?;
        }
        let mut outs = ArrayVec::<PlanesMut<'_, F>, MAX_AUDIO_PORTS>::new();
        let mut rest = &mut outputs[..given];
        for &channels in &shape.outputs {
            let (port, after) = rest.split_at_mut(channels * frames);
            rest = after;
            outs.try_push(PlanesMut::new(port, count(channels)?).map_err(|_| Failed::Request)?)
                .map_err(|_| Failed::Request)?;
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
        let processed = processor.process(block, out).map_err(Failed::Plugin);
        reset.and(processed).map(|status| (frames, Some(status)))
    }
}

fn count(channels: usize) -> Result<ChannelCount, Failed> {
    u32::try_from(channels)
        .ok()
        .and_then(|n| ChannelCount::try_from(n).ok())
        .ok_or(Failed::Request)
}

#[cfg(test)]
mod tests;
