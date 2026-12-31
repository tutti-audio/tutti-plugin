//! `tutti-plugin-slot` over both hostings, with the test plugin. Every trial runs on the main thread, one after another.
//!
//! `cargo build -p tutti-shared-plugin` and `cargo build -p tutti-plugin-contract --examples` first, as the contract.

#![allow(unsafe_code, reason = "a waker that does something as it is cloned")]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
use std::time::{Duration, Instant};

use libtest_mimic::{Arguments, Trial};
use tutti_buffers::{MaxBlock, Planes, PlanesMut};
use tutti_plugin_client::{Reports, Server, Timeouts};
use tutti_plugin_contract::{Format, PluginFiles, spec};
use tutti_plugin_db::{ClapId, ClassUid, PluginId};
use tutti_plugin_host as host;
use tutti_plugin_slot::{Away, Instance, PluginSlot, SlotEvent, SlotProcessor};
use tutti_plugin_types::{
    Capacity, EditKind, Host, Layout, Notice, Output, ParamId, PluginSource, Process, Setup,
};
use tutti_rt_main_thread::MainThreadMarker;
use tutti_rt_notify::Notifiers;
use tutti_units::{Normalized, SampleRate, Samples};

/// Only a hang runs this out.
const LIMIT: Duration = Duration::from_secs(60);
const FRAMES: usize = 64;
/// `Script`, whose value makes the test plugin act in a block.
const SCRIPT: u32 = 4;

fn source(files: &PluginFiles, format: Format) -> PluginSource {
    let id = match format {
        Format::Clap => PluginId::Clap(ClapId::new(spec::CLAP_ID.to_owned()).expect("an id")),
        _ => {
            let mut bytes = spec::VST3_COMPONENT;
            if cfg!(windows) {
                bytes[..4].reverse();
                bytes[4..6].reverse();
                bytes[6..8].reverse();
            }
            PluginId::Vst3(ClassUid::from(bytes))
        }
    };
    PluginSource::new(files.file(format)).with_id(id)
}

fn server() -> Server {
    let name = format!("contract-server{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().expect("the running executable's path");
    let path: PathBuf = exe
        .ancestors()
        .skip(1)
        .map(|dir| dir.join("examples").join(&name))
        .find(|path| path.is_file())
        .expect("`cargo build -p tutti-plugin-contract --examples` first");
    Server::spawn(path, Timeouts::new().with_spawn(LIMIT))
        .wait()
        .expect("the server starts")
}

fn test_host() -> Host {
    Host::new("tutti-plugin-slot tests", "1.0")
}

fn in_process(files: &PluginFiles, format: Format, host: &Host) -> host::Plugin {
    let main = MainThreadMarker::new().expect("a trial runs on the main thread");
    host::Plugin::load(source(files, format), host, main)
        .wait()
        .expect("loads")
}

fn in_server(
    server: &Server,
    files: &PluginFiles,
    format: Format,
) -> (tutti_plugin_client::Plugin, Reports) {
    server
        .load(source(files, format), &test_host())
        .wait()
        .expect("loads")
}

fn setup(files: &PluginFiles, format: Format) -> Setup {
    let mut plugin = in_process(files, format, &test_host());
    let layout = Layout::default_for(&plugin.ports().expect("ports"));
    let block = MaxBlock::new(Samples::new(FRAMES)).expect("a block");
    Setup::new(SampleRate::HZ_44100, block, layout)
}

fn id(raw: u32) -> ParamId {
    ParamId::new(raw)
}

fn n(value: f64) -> Normalized {
    Normalized::new(value).expect("a normalized value")
}

/// One block, or the gap there is in its place, on a thread of its own: a plugin in this process does not play on the
/// thread that loaded it.
fn block<P: Instance>(processor: &mut SlotProcessor<P, f32>, layout: &Layout) -> Result<(), Away> {
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| played(processor, layout));
        audio.join().expect("a block")
    })
}

fn played<P: Instance>(processor: &mut SlotProcessor<P, f32>, layout: &Layout) -> Result<(), Away> {
    let silence = [0.0_f32; FRAMES * 8];
    let inputs: Vec<_> = layout
        .inputs()
        .iter()
        .flatten()
        .map(|map| {
            let length = FRAMES * map.channels().count();
            Planes::new(&silence[..length], map.channels()).expect("planes")
        })
        .collect();
    let mut audio: Vec<_> = layout
        .outputs()
        .iter()
        .flatten()
        .map(|map| {
            (
                vec![0.0_f32; FRAMES * map.channels().count()],
                map.channels(),
            )
        })
        .collect();
    let mut outputs: Vec<_> = audio
        .iter_mut()
        .map(|(samples, channels)| PlanesMut::new(samples, *channels).expect("planes"))
        .collect();
    let mut out = Output::new(&Capacity::default());
    match processor.try_begin() {
        Ok(mut playing) => {
            let block = Process::new(Samples::new(FRAMES))
                .audio_in(&inputs)
                .audio_out(&mut outputs);
            playing
                .process_deadline(block, Instant::now() + LIMIT, &mut out)
                .expect("a block");
            Ok(())
        }
        Err(gap) => Err(gap.fill(&mut outputs).away),
    }
}

fn install<P: Instance>(slot: &mut PluginSlot<P>, plugin: P) {
    let call = slot
        .install(plugin)
        .unwrap_or_else(|failed| panic!("refused: {}", failed.into_parts().1));
    slot.wait(call).expect("installed");
}

fn saved_value<P: Instance>(slot: &mut PluginSlot<P>, param: u32) -> f64 {
    let call = slot.save().expect("asked");
    let saved = slot.wait(call).expect("saved");
    let found = saved.params.iter().find(|p| p.id == id(param));
    found.expect("a knob").value.get()
}

fn knob<P: Instance>(slot: &PluginSlot<P>, param: u32, value: f64) {
    slot.params()
        .param(id(param))
        .expect("a knob")
        .store(n(value));
}

/// Load, play, save, and load again elsewhere, with a knob turned before and after the plugin was replaced.
fn a_slot_keeps_its_knobs<P: Instance>(mut load: impl FnMut() -> P, setup: Setup) {
    let mut slot = PluginSlot::<P>::new(setup.clone());
    let mut processor = slot.processor();
    assert_eq!(block(&mut processor, &setup.layout), Err(Away::Empty));
    install(&mut slot, load());
    // It has other parameters than the empty slot had.
    assert_eq!(block(&mut processor, &setup.layout), Err(Away::Changed));
    let mut processor = slot.processor();
    knob(&slot, spec::id::GAIN, 0.25);
    assert!(processor.has_work());
    block(&mut processor, &setup.layout).expect("plays");
    assert_eq!(saved_value(&mut slot, spec::id::GAIN), 0.25);

    // Another instance in its place gets what this one had.
    install(&mut slot, load());
    block(&mut processor, &setup.layout).expect("the processor plays the new one");
    assert_eq!(saved_value(&mut slot, spec::id::GAIN), 0.25);

    let call = slot.save().expect("asked");
    let saved = slot.wait(call).expect("saved");
    let mut again = PluginSlot::<P>::from_saved(saved.clone(), setup.clone());
    assert_eq!(
        again.params().param(id(spec::id::GAIN)).map(|k| k.load()),
        Some(n(0.25))
    );
    install(&mut again, load());
    assert_eq!(saved_value(&mut again, spec::id::GAIN), 0.25);

    knob(&again, spec::id::GAIN, 0.75);
    let call = again.restore(&saved).expect("asked");
    assert!(
        again.wait(call).expect("restored").is_empty(),
        "all were taken"
    );
    assert_eq!(saved_value(&mut again, spec::id::GAIN), 0.25);

    // A newer processor takes the plugin over.
    let mut newer = slot.processor();
    block(&mut newer, &setup.layout).expect("plays");
    assert_eq!(block(&mut processor, &setup.layout), Err(Away::Replaced));
    drop(newer);
    block(&mut processor, &setup.layout).expect("plays again");

    let call = slot.configure(setup.clone()).expect("asked");
    slot.wait(call).expect("configured");
    block(&mut processor, &setup.layout).expect("plays on");
    assert_eq!(saved_value(&mut slot, spec::id::GAIN), 0.25);
}

fn a_slot_outlives_its_server() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let first = server();
    let mut slot = PluginSlot::<(tutti_plugin_client::Plugin, Reports)>::new(setup.clone());
    install(&mut slot, in_server(&first, &files, Format::Clap));
    let mut processor = slot.processor();
    knob(&slot, spec::id::GAIN, 0.25);
    block(&mut processor, &setup.layout).expect("plays");
    assert_eq!(saved_value(&mut slot, spec::id::GAIN), 0.25);
    first.kill();
    let start = Instant::now();
    loop {
        if let Some(SlotEvent::Ended(_)) = slot.try_next_event() {
            break;
        }
        assert!(start.elapsed() < LIMIT, "the end was not said");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(block(&mut processor, &setup.layout), Err(Away::Empty));
    let second = server();
    install(&mut slot, in_server(&second, &files, Format::Clap));
    block(&mut processor, &setup.layout).expect("plays the new one");
    assert_eq!(saved_value(&mut slot, spec::id::GAIN), 0.25);
}

/// Waits for the tick's thread to have woken, once.
fn woken(hooked: &Hooked) -> usize {
    let start = Instant::now();
    while hooked.wakes.load(Ordering::SeqCst) == 0 && start.elapsed() < LIMIT {
        std::thread::sleep(Duration::from_millis(1));
    }
    hooked.wakes.load(Ordering::SeqCst)
}

/// Counts its wakes, and does something once as it is cloned the second time: the first clone is the slot's own, before
/// it looks; the next is the listener's, after the look and before the sleep.
struct Hooked {
    wakes: AtomicUsize,
    clones: AtomicUsize,
    hook_at: usize,
    hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

const VTABLE: RawWakerVTable = RawWakerVTable::new(
    |data| {
        // SAFETY: `data` is an `Arc<Hooked>` turned into a pointer, which this reference keeps.
        let hooked = unsafe { &*data.cast::<Hooked>() };
        if hooked.clones.fetch_add(1, Ordering::SeqCst) + 1 == hooked.hook_at {
            let hook = hooked.hook.lock().expect("a hook").take();
            if let Some(hook) = hook {
                hook();
            }
        }
        // SAFETY: the count of the `Arc` this pointer is one of.
        unsafe { Arc::increment_strong_count(data.cast::<Hooked>()) };
        RawWaker::new(data, &VTABLE)
    },
    |data| {
        // SAFETY: `wake` takes one count.
        let hooked = unsafe { Arc::from_raw(data.cast::<Hooked>()) };
        hooked.wakes.fetch_add(1, Ordering::SeqCst);
    },
    |data| {
        // SAFETY: the pointer is kept by the waker that lends it.
        let hooked = unsafe { &*data.cast::<Hooked>() };
        hooked.wakes.fetch_add(1, Ordering::SeqCst);
    },
    // SAFETY: a drop takes one count.
    |data| drop(unsafe { Arc::from_raw(data.cast::<Hooked>()) }),
);

fn hooked(hook_at: usize, hook: impl FnOnce() + Send + 'static) -> (Arc<Hooked>, Waker) {
    let hooked = Arc::new(Hooked {
        wakes: AtomicUsize::new(0),
        clones: AtomicUsize::new(0),
        hook_at,
        hook: Mutex::new(Some(Box::new(hook))),
    });
    let data = Arc::into_raw(Arc::clone(&hooked)).cast::<()>();
    // SAFETY: the vtable keeps the contract of `Waker` over an `Arc<Hooked>`, which is `Send` and `Sync`.
    let waker = unsafe { Waker::from_raw(RawWaker::new(data, &VTABLE)) };
    (hooked, waker)
}

/// A CLAP plugin in this process whose next block turns its own knob, which only that block says: `with_notify` does
/// not run for it.
struct Knob {
    slot: PluginSlot<host::Plugin>,
    processor: Arc<Mutex<SlotProcessor<host::Plugin>>>,
    layout: Layout,
    _notifiers: Notifiers,
    _files: PluginFiles,
}

impl Knob {
    fn new() -> Knob {
        let files = PluginFiles::new();
        let setup = setup(&files, Format::Clap);
        let mut slot = PluginSlot::<host::Plugin>::new(setup.clone());
        let (notifiers, tick) = Notifiers::new();
        std::thread::spawn(move || tick.expect("a tick").run());
        let notifier = slot.notifier(&notifiers);
        let host = test_host().with_notify(move || notifier.notify());
        install(&mut slot, in_process(&files, Format::Clap, &host));
        let mut processor = slot.processor();
        knob(&slot, SCRIPT, 0.0);
        block(&mut processor, &setup.layout).expect("plays");
        knob(
            &slot,
            SCRIPT,
            f64::from(spec::trigger::EDIT_GESTURE) / 255.0,
        );
        let mut knob = Knob {
            slot,
            processor: Arc::new(Mutex::new(processor)),
            layout: setup.layout,
            _notifiers: notifiers,
            _files: files,
        };
        knob.drain();
        knob
    }

    fn turn(processor: &Mutex<SlotProcessor<host::Plugin>>, layout: &Layout) {
        block(&mut processor.lock().expect("a processor"), layout).expect("plays");
    }

    fn drain(&mut self) {
        while self.slot.try_next_event().is_some() {}
    }

    fn says_the_edit(&mut self, waker: &Waker) -> bool {
        let mut context = Context::from_waker(waker);
        while let Poll::Ready(event) = self.slot.poll_next_event(&mut context) {
            if let SlotEvent::Notice(Notice::Edit {
                kind: EditKind::Value(value),
                ..
            }) = event
            {
                assert_eq!(value, n(0.5));
                return true;
            }
        }
        false
    }
}

fn news_before_the_look_is_taken() {
    let mut plugin = Knob::new();
    Knob::turn(&plugin.processor, &plugin.layout);
    let (_, waker) = hooked(0, || {});
    assert!(plugin.says_the_edit(&waker));
}

fn news_between_the_look_and_the_sleep_is_not_lost() {
    let mut plugin = Knob::new();
    let (processor, layout) = (Arc::clone(&plugin.processor), plugin.layout.clone());
    let (hooked, waker) = hooked(2, move || Knob::turn(&processor, &layout));
    let is_told = plugin.says_the_edit(&waker);
    assert!(
        hooked.hook.lock().expect("a hook").is_none(),
        "the block ran"
    );
    assert!(
        is_told || woken(&hooked) > 0,
        "the task would sleep on news"
    );
}

fn news_after_the_sleep_wakes() {
    let mut plugin = Knob::new();
    let (hooked, waker) = hooked(0, || {});
    assert!(!plugin.says_the_edit(&waker));
    assert_eq!(hooked.wakes.load(Ordering::SeqCst), 0);
    Knob::turn(&plugin.processor, &plugin.layout);
    assert_eq!(woken(&hooked), 1, "a block that told something wakes");
    assert!(plugin.says_the_edit(&waker));
}

fn a_wait_with_no_notifier_panics() {
    let files = PluginFiles::new();
    let mut slot = PluginSlot::<host::Plugin>::new(setup(&files, Format::Clap));
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        slot.poll_next_event(&mut Context::from_waker(Waker::noop()))
    }));
    let panic = caught.expect_err("nothing would wake it");
    let message = panic.downcast_ref::<&str>().map(|s| (*s).to_owned());
    let message = message.or_else(|| panic.downcast_ref::<String>().cloned());
    let message = message.expect("a message");
    assert!(
        message.contains("notifier") && message.contains("with_notify"),
        "{message}"
    );
}

fn main() {
    let mut trials = Vec::new();
    let mut trial = |name: &str, run: Box<dyn FnOnce() + Send>| {
        trials.push(Trial::test(name, move || {
            run();
            Ok(())
        }));
    };
    for format in [Format::Clap, Format::Vst3] {
        trial(
            &format!("{format}::a_slot_keeps_its_knobs"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = setup(&files, format);
                a_slot_keeps_its_knobs(|| in_process(&files, format, &test_host()), setup);
            }),
        );
        trial(
            &format!("{format}::server::a_slot_keeps_its_knobs"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = setup(&files, format);
                let server = server();
                a_slot_keeps_its_knobs(|| in_server(&server, &files, format), setup);
            }),
        );
    }
    trial(
        "clap::server::a_slot_outlives_its_server",
        Box::new(a_slot_outlives_its_server),
    );
    trial(
        "clap::news_before_the_look_is_taken",
        Box::new(news_before_the_look_is_taken),
    );
    trial(
        "clap::news_between_the_look_and_the_sleep_is_not_lost",
        Box::new(news_between_the_look_and_the_sleep_is_not_lost),
    );
    trial(
        "clap::news_after_the_sleep_wakes",
        Box::new(news_after_the_sleep_wakes),
    );
    trial(
        "clap::a_wait_with_no_notifier_panics",
        Box::new(a_wait_with_no_notifier_panics),
    );

    let mut arguments = Arguments::from_args();
    // On the main thread, where a plugin in this process is loaded.
    arguments.test_threads = Some(1);
    libtest_mimic::run(&arguments, trials).exit();
}
