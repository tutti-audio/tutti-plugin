//! The plugin reads the app's audio and asks for playback, from threads of its own, each case in both hostings.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use libloading::Library;
use tutti_buffers::ChannelCount;
use tutti_plugin_contract::{Format, PluginFiles};
use tutti_plugin_host::tutti_ara::{
    AudioAccess, AudioBuffers, AudioReader, AudioSourceId, AudioSourceProperties,
    DocumentProperties, ErrorKind, Event, HostServices, PersistentId, PlaybackRequest, ReadError,
    ReaderFormat, TransformationFlags,
};
use tutti_plugin_types::ProcessMode;
use tutti_units::{FrameOffset, SampleRate, Samples};

use crate::doors::{self, Read, Shape};
use crate::hosting::{Document, Hosting, Plugin, trial, trials};
use crate::support::shell;

trials!(a_server_killed_inside_a_read_drops_the_app_s_readers,);

/// Lists each case as two trials, one per hosting.
macro_rules! both {
    ($($case:ident),* $(,)?) => {
        pub(crate) fn both() -> Vec<libtest_mimic::Trial> {
            vec![$(
                trial(module_path!(), concat!("in_process::", stringify!($case)), || {
                    $case(&Bench::in_process());
                }),
                trial(module_path!(), concat!("server::", stringify!($case)), || {
                    $case(&Bench::server());
                }),
            )*]
        }
    };
}

both!(
    reads_are_the_app_s_samples_whatever_their_length_width_and_channels,
    a_read_the_app_fails_is_silence_and_a_read_failure,
    a_read_the_app_panics_in_is_counted_and_ends_its_reader,
    two_plugin_threads_are_inside_the_app_at_once,
    two_threads_of_a_plugin_s_read_two_readers_over_one_exchange,
    samples_access_is_off_once_the_reader_that_has_read_is_dropped,
    a_playback_request_runs_notify_and_is_in_the_events,
    a_block_rendered_offline_reads_the_app_s_audio_and_a_realtime_one_does_not,
    a_read_refused_in_a_block_is_counted_for_the_plugin_that_made_it,
);

/// Only a hang runs this out.
const LIMIT: Duration = Duration::from_secs(60);

/// The length of every source.
const LENGTH: i64 = 400_000;

/// The most bytes of samples one call of the app's reader is for in a server (`wire::audio::DATA`).
const PART: i64 = tutti_plugin_wire::audio::DATA as i64;

/// What a sample of the app's is: it says its channel and its frame, and is exact at 32 bits.
fn sample(channel: u32, frame: i64) -> f64 {
    f64::from(channel) * 1_000_000.0 + frame as f64 + 0.5
}

/// Where the case's plugin makes its calls from.
#[derive(Clone)]
enum Doors {
    Here(Arc<Library>),
    There(SocketAddr, PathBuf),
}

impl Doors {
    fn of(path: &Path) -> Doors {
        // SAFETY: the ARA test shell, whose loading runs no code that asks anything of its loader.
        let library = unsafe { Library::new(path) }.expect("the library opens");
        Doors::Here(Arc::new(library))
    }

    /// Runs `command` on a thread of the plugin's; `None` when its process ended first.
    fn run(&self, command: &str) -> Option<Vec<u8>> {
        match self {
            Doors::Here(library) => Some(doors::run(library, command)),
            Doors::There(address, path) => doors::ask(*address, path, command),
        }
    }

    fn read(&self, shape: Shape) -> Option<Read> {
        let answer = self.run(&doors::command("read", shape))?;
        Some(doors::read_of(&answer))
    }
}

struct Bench {
    plugin_files: PluginFiles,
    hosting: Hosting,
    doors: Doors,
}

impl Bench {
    fn in_process() -> Bench {
        let plugin_files = PluginFiles::ara_shell();
        let doors = Doors::of(plugin_files.file(Format::Clap));
        Bench {
            plugin_files,
            hosting: Hosting::InProcess,
            doors,
        }
    }

    fn server() -> Bench {
        let plugin_files = PluginFiles::ara_shell();
        let (server, dir) = crate::server::logging_server();
        // Written before the server answered anything.
        let address = std::fs::read_to_string(dir.path().join("doors")).expect("the address");
        let address = address.parse().expect("an address");
        let doors = Doors::There(address, plugin_files.file(Format::Clap).to_owned());
        Bench {
            plugin_files,
            hosting: Hosting::Server(server),
            doors,
        }
    }

    /// The calls of the plugin in `format`, whose library is an image of its own.
    fn doors(&self, format: Format) -> Doors {
        let path = self.plugin_files.library(format);
        match &self.doors {
            Doors::Here(_) => Doors::of(&path),
            Doors::There(address, _) => Doors::There(*address, path),
        }
    }

    fn in_a_server(&self) -> bool {
        matches!(self.hosting, Hosting::Server(_))
    }
}

/// What the app's reader does once it has written its samples, for a source.
type Then = Box<dyn Fn(u64) -> Result<(), ReadError> + Send + Sync>;

struct App {
    then: Then,
    /// The calls of the app's readers: the source, the position and the frames.
    calls: Mutex<Vec<(u64, i64, usize)>>,
    inside: AtomicUsize,
    /// The most calls that were inside at once.
    most: AtomicUsize,
    /// The sources of the readers dropped.
    dropped: Mutex<Sender<u64>>,
}

struct Audio(Arc<App>);

struct Reader {
    source: u64,
    app: Arc<App>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        // A case that is over listens no more.
        let _ = self
            .app
            .dropped
            .lock()
            .expect("the sender")
            .send(self.source);
    }
}

impl AudioAccess for Audio {
    fn open(
        &self,
        source: AudioSourceId,
        _: ReaderFormat,
    ) -> Result<Box<dyn AudioReader>, ReadError> {
        Ok(Box::new(Reader {
            source: source.get(),
            app: Arc::clone(&self.0),
        }))
    }
}

impl AudioReader for Reader {
    fn read(
        &mut self,
        position: FrameOffset,
        buffers: &mut AudioBuffers<'_>,
    ) -> Result<(), ReadError> {
        let app = &self.app;
        let frames = buffers.frames().get();
        app.calls
            .lock()
            .expect("the calls")
            .push((self.source, position.get(), frames));
        let inside = app.inside.fetch_add(1, Ordering::SeqCst) + 1;
        app.most.fetch_max(inside, Ordering::SeqCst);
        for channel in 0..buffers.channels().count() {
            let number = channel as u32;
            // Frames outside the source are left as they came: silence.
            let own = (0..frames).filter_map(|i| {
                let frame = position.get() + i as i64;
                (0..LENGTH)
                    .contains(&frame)
                    .then(|| (i, sample(number, frame)))
            });
            if let Some(out) = buffers.channel_f32(channel) {
                own.for_each(|(i, value)| out[i] = value as f32);
            } else if let Some(out) = buffers.channel_f64(channel) {
                own.for_each(|(i, value)| out[i] = value);
            }
        }
        let answer = (app.then)(self.source);
        app.inside.fetch_sub(1, Ordering::SeqCst);
        answer
    }
}

/// A plugin and a document of it whose app's audio is an [`App`].
struct Case {
    document: Document,
    app: Arc<App>,
    dropped: Receiver<u64>,
    /// How many sources the plugin has a reader of.
    readers: i32,
    plugin: Plugin,
}

impl Case {
    fn new(bench: &Bench, threads: usize, then: Then) -> Case {
        Case::with(bench, Format::Clap, threads, then, |services| services)
    }

    fn with(
        bench: &Bench,
        format: Format,
        threads: usize,
        then: Then,
        services: impl FnOnce(
            tutti_plugin_host::tutti_ara::HostServicesBuilder,
        ) -> tutti_plugin_host::tutti_ara::HostServicesBuilder,
    ) -> Case {
        let plugin = shell(&bench.hosting, &bench.plugin_files, format);
        let threads = std::num::NonZeroUsize::new(threads).expect("some");
        let init = plugin
            .ara_factory()
            .expect("readable")
            .expect("the test plugin has ARA")
            .initialize()
            .with_audio_threads(threads);
        let (sender, dropped) = mpsc::channel();
        let app = Arc::new(App {
            then,
            calls: Mutex::default(),
            inside: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
            dropped: Mutex::new(sender),
        });
        let document = init.create_controller(
            services(HostServices::builder(Audio(Arc::clone(&app)))).build(),
            &DocumentProperties::new().with_name("doc"),
        );
        Case {
            document,
            app,
            dropped,
            readers: 0,
            plugin,
        }
    }

    /// A source of `channels` channels with a reader of the plugin's: its id, and the reads of that reader.
    fn source(&mut self, channels: u32, is_64_bit: bool) -> (AudioSourceId, Shape) {
        let reader = self.readers;
        self.readers += 1;
        let number = u64::try_from(self.readers).expect("a number");
        let id = AudioSourceId::new(number);
        let mut edit = self.document.edit();
        let name = format!("source {number}");
        edit.create_audio_source(
            id,
            &AudioSourceProperties::new(
                PersistentId::new(&name).expect("an id"),
                Samples::new(LENGTH as usize),
                SampleRate::HZ_48000,
                ChannelCount::try_from(channels).expect("a count"),
            ),
        );
        let script = format!("hold_readers {}\n", 1 + u8::from(is_64_bit));
        edit.restore(&crate::server::script(&script));
        edit.finish();
        self.document.samples_access(id, true);
        let shape = Shape {
            reader,
            position: 0,
            frames: 64,
            channels,
            is_64_bit,
        };
        (id, shape)
    }

    fn calls(&self) -> Vec<(u64, i64, usize)> {
        std::mem::take(&mut *self.app.calls.lock().expect("the calls"))
    }

    /// What the plugin told on its own threads has arrived: a server sends it with its next answer.
    fn hear(&mut self) {
        self.document.notify_model_updates();
        self.document
            .is_licensed(&[], TransformationFlags::empty(), false);
    }
}

fn answers() -> Then {
    Box::new(|_| Ok(()))
}

/// The samples of `shape` are the app's, and silence outside the source.
#[track_caller]
fn right(shape: Shape, read: &Read) {
    assert!(read.done, "{shape:?}");
    let frames = shape.frames as usize;
    assert_eq!(read.samples.len(), frames * shape.channels as usize);
    for (at, &got) in read.samples.iter().enumerate() {
        let channel = (at / frames) as u32;
        let frame = shape.position + (at % frames) as i64;
        let own = if (0..LENGTH).contains(&frame) {
            sample(channel, frame)
        } else {
            0.0
        };
        assert!(
            got == own,
            "{shape:?}: channel {channel}, frame {frame}: {got}, not {own}"
        );
    }
}

fn reads_are_the_app_s_samples_whatever_their_length_width_and_channels(bench: &Bench) {
    let mut case = Case::new(bench, 1, answers());
    for (channels, is_64_bit) in [(2, false), (2, true), (6, false), (6, true)] {
        let (id, shape) = case.source(channels, is_64_bit);
        let part = PART / (i64::from(channels) * if is_64_bit { 8 } else { 4 });
        for (position, frames) in [
            (-5, 64),
            // Two parts to their ends, and a read that ends in the middle of its third.
            (7, 2 * part),
            (11, 2 * part + 1000),
            // Past the source's end, from before a part's end.
            (LENGTH - 1000, part + 2000),
        ] {
            let shape = Shape {
                position,
                frames,
                ..shape
            };
            right(shape, &bench.doors.read(shape).expect("read"));
            // A server asks the app part by part; in process the plugin calls it itself.
            let most = if bench.in_a_server() { part } else { frames };
            let parts: Vec<_> = (0..frames)
                .step_by(most as usize)
                .map(|at| (id.get(), position + at, most.min(frames - at) as usize))
                .collect();
            assert_eq!(case.calls(), parts, "{shape:?}");
        }
    }
}

fn a_read_the_app_fails_is_silence_and_a_read_failure(bench: &Bench) {
    // The app fails after writing, so that silence is not what it wrote.
    let failing = Arc::new(AtomicBool::new(true));
    let fails = Arc::clone(&failing);
    let mut case = Case::new(
        bench,
        1,
        Box::new(move |_| match fails.load(Ordering::SeqCst) {
            true => Err(ReadError::new("the disk went away")),
            false => Ok(()),
        }),
    );
    let (id, shape) = case.source(2, false);
    let read = bench.doors.read(shape).expect("answered");
    assert!(!read.done);
    assert_eq!(read.samples, [0.0; 128]);
    case.hear();
    let failures = case.document.read_failures();
    let [failure] = &failures[..] else {
        panic!("{failures:?}");
    };
    assert_eq!(failure.audio_source, id);
    assert!(failure.error.to_string().contains("the disk went away"));
    failing.store(false, Ordering::SeqCst);
    right(shape, &bench.doors.read(shape).expect("read"));
}

fn a_read_the_app_panics_in_is_counted_and_ends_its_reader(bench: &Bench) {
    let mut case = Case::new(bench, 1, Box::new(|_| panic!("a test's read")));
    let (_, shape) = case.source(2, false);
    case.hear();
    assert_eq!(case.document.counts().panics, 0);
    let read = bench.doors.read(shape).expect("answered");
    assert!(!read.done);
    assert_eq!(read.samples, [0.0; 128]);
    assert_eq!(case.calls().len(), 1);
    case.hear();
    assert_eq!(case.document.counts().panics, 1);
    assert!(!bench.doors.read(shape).expect("answered").done);
    assert_eq!(case.calls(), [], "the reader reads no more");
}

/// Two calls of the app's that each wait for the other.
#[derive(Default)]
struct Meet {
    inside: Mutex<usize>,
    came: Condvar,
    missed: AtomicBool,
}

impl Meet {
    fn meet(&self) {
        let mut inside = self.inside.lock().expect("the count");
        *inside += 1;
        self.came.notify_all();
        let (_inside, waited) = self
            .came
            .wait_timeout_while(inside, LIMIT, |inside| *inside < 2)
            .expect("the count");
        self.missed.fetch_or(waited.timed_out(), Ordering::SeqCst);
    }
}

/// `read` of each of `shapes`, on a thread of its own.
fn at_once(doors: &Doors, shapes: [Shape; 2], reads: usize) -> [Vec<Read>; 2] {
    shapes
        .map(|shape| {
            let doors = doors.clone();
            thread::spawn(move || {
                (0..reads)
                    .map(|_| doors.read(shape).expect("answered"))
                    .collect()
            })
        })
        .map(|reading| reading.join().expect("read"))
}

fn two_plugin_threads_are_inside_the_app_at_once(bench: &Bench) {
    let meet = Arc::new(Meet::default());
    let meeting = Arc::clone(&meet);
    let mut case = Case::new(
        bench,
        2,
        Box::new(move |_| {
            meeting.meet();
            Ok(())
        }),
    );
    let shapes = [case.source(2, false).1, case.source(2, false).1];
    for (shape, reads) in shapes.into_iter().zip(at_once(&bench.doors, shapes, 1)) {
        right(shape, &reads[0]);
    }
    assert!(
        !meet.missed.load(Ordering::SeqCst),
        "one read waited for the other to end"
    );
}

fn two_threads_of_a_plugin_s_read_two_readers_over_one_exchange(bench: &Bench) {
    let mut case = Case::new(bench, 1, answers());
    let shapes = [case.source(2, false).1, case.source(6, false).1];
    for (shape, reads) in shapes.into_iter().zip(at_once(&bench.doors, shapes, 200)) {
        for read in reads {
            right(shape, &read);
        }
    }
    assert_eq!(case.calls().len(), 400);
    if bench.in_a_server() {
        assert_eq!(
            case.app.most.load(Ordering::SeqCst),
            1,
            "one thread answers"
        );
    }
}

/// The plugin has no read running when it is told to stop: what the header asks of it.
fn samples_access_is_off_once_the_reader_that_has_read_is_dropped(bench: &Bench) {
    let mut case = Case::new(bench, 1, answers());
    let (id, shape) = case.source(2, false);
    right(shape, &bench.doors.read(shape).expect("read"));
    assert!(case.dropped.try_recv().is_err(), "dropped while in use");
    case.document.samples_access(id, false);
    assert_eq!(case.dropped.try_recv(), Ok(id.get()));
}

fn a_playback_request_runs_notify_and_is_in_the_events(bench: &Bench) {
    let (woken, wakes) = mpsc::channel();
    let mut case = Case::with(bench, Format::Clap, 1, answers(), |services| {
        services
            .with_playback_requests(8)
            .with_playback_notify(move || {
                let _ = woken.send(());
            })
    });
    assert_eq!(case.document.events(), []);
    bench.doors.run("playback").expect("asked");
    wakes.recv_timeout(LIMIT).expect("the wake runs");
    let request = Event::PlaybackRequest(PlaybackRequest::Start);
    assert_eq!(case.document.events(), [request]);
}

/// The header lets a plugin read on a thread that renders offline, and on no realtime one.
fn a_block_rendered_offline_reads_the_app_s_audio_and_a_realtime_one_does_not(bench: &Bench) {
    for &format in Format::ALL {
        for (mode, reads) in [(ProcessMode::Offline, 1), (ProcessMode::Realtime, 0)] {
            let mut case = Case::with(bench, format, 1, answers(), |services| services);
            let (id, _) = case.source(1, false);
            let doors = bench.doors(format);
            doors.run("read-in-process").expect("armed");
            let (controller, mut processor) = case.plugin.activate_in(mode);
            crate::hosting::run_a_block(crate::bind::ports(format), &mut processor);
            assert_eq!(
                std::mem::take(&mut *case.app.calls.lock().expect("the calls")),
                vec![(id.get(), 0, 1); reads],
                "{format:?} {mode:?}"
            );
            assert_eq!(processor.counts().ara_reads_refused, 1 - reads as u64);
            let _plugin = controller.deactivate(processor);
        }
    }
}

/// Two plugins of one process, one after the other on the same thread.
fn a_read_refused_in_a_block_is_counted_for_the_plugin_that_made_it(bench: &Bench) {
    let mut case = Case::new(bench, 1, answers());
    case.source(1, false);
    let other = shell(&bench.hosting, &bench.plugin_files, Format::Vst3);
    bench.doors.run("read-in-process").expect("armed");
    let (controller, mut reading) = case.plugin.activate();
    let (other, mut quiet) = other.activate();
    for _ in 0..3 {
        crate::hosting::run_a_block(crate::bind::ports(Format::Clap), &mut reading);
        crate::hosting::run_a_block(crate::bind::ports(Format::Vst3), &mut quiet);
    }
    assert_eq!(reading.counts().ara_reads_refused, 3);
    assert_eq!(quiet.counts().ara_reads_refused, 0);
    let _plugins = (controller.deactivate(reading), other.deactivate(quiet));
}

fn a_server_killed_inside_a_read_drops_the_app_s_readers() {
    let bench = Bench::server();
    let (entered, inside) = mpsc::channel();
    let (go, gate) = mpsc::channel::<()>();
    let (entered, gate) = (Mutex::new(entered), Mutex::new(gate));
    let mut case = Case::new(
        &bench,
        1,
        Box::new(move |_| {
            let _ = entered.lock().expect("the sender").send(());
            let _ = gate.lock().expect("the gate").recv_timeout(LIMIT);
            Ok(())
        }),
    );
    let shapes = [case.source(2, false).1, case.source(2, false).1];
    let doors = bench.doors.clone();
    let reading = thread::spawn(move || doors.read(shapes[0]));
    inside.recv_timeout(LIMIT).expect("a read begins");
    let Hosting::Server(server) = &bench.hosting else {
        unreachable!("made a server's");
    };
    server.kill();
    let read = reading.join().expect("the asker ends");
    assert!(read.is_none(), "the server has ended: {read:?}");
    let Document::Remote(document) = &mut case.document else {
        unreachable!("made a server's");
    };
    let store = document.store(None).wait_timeout(LIMIT);
    let Err(tutti_plugin_client::WaitTimeoutError::Failed(error)) = store else {
        panic!("answered by a server that has ended");
    };
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    go.send(()).expect("waited for");
    let mut dropped: Vec<_> = (0..2)
        .map(|_| case.dropped.recv_timeout(LIMIT).expect("dropped"))
        .collect();
    dropped.sort_unstable();
    assert_eq!(dropped, [1, 2]);
}
