//! `tutti-plugin-slot` over both hostings, with the test plugin. Every trial runs on the main thread, one after another.
//!
//! `cargo build -p tutti-shared-plugin` and `cargo build -p tutti-plugin-contract --examples` first, as the contract.

#![allow(unsafe_code, reason = "a waker that does something as it is cloned")]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
use std::time::{Duration, Instant};

use libtest_mimic::{Arguments, Trial};
use tutti_buffers::{MaxBlock, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_plugin_client::{Reports, Server, Timeouts};
use tutti_plugin_contract::{Format, PluginFiles, spec};
use tutti_plugin_db::{ClapId, ClassUid, PluginId};
use tutti_plugin_host as host;
use tutti_plugin_slot::{
    Away, InstallError, Instance, PluginSlot, SavedParam, SavedSlot, SlotEvent, SlotProcessor,
};
use tutti_plugin_types::StatePurpose;
use tutti_plugin_types::{
    Capacity, EditKind, ErrorKind, Host, Layout, Notice, Output, ParamChange, ParamId,
    PluginSource, Process, Setup, State, TryWaitError,
};
use tutti_rt_main_thread::MainThreadMarker;
use tutti_rt_notify::Notifiers;
use tutti_shared_plugin::transcript::{self, Saved};
use tutti_units::{Normalized, SampleRate, Samples};

/// The slot crate's example, which its documentation shows.
#[allow(
    dead_code,
    unreachable_pub,
    reason = "an example: its `main` and `play` need an app"
)]
#[path = "../../../../crates/tutti-plugin-slot/examples/app.rs"]
mod app;

/// What a block does to the slot, and the slot does between blocks.
mod ara;
mod lives;
mod loading;
mod session;
mod turns;
/// A slot and a plugin that play different sample types.
mod width;

/// A block the trials run inside `assert_no_alloc` aborts the process on an allocation or a free.
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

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

fn server_path() -> PathBuf {
    let name = format!("contract-server{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().expect("the running executable's path");
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("examples").join(&name))
        .find(|path| path.is_file())
        .expect("`cargo build -p tutti-plugin-contract --examples` first")
}

fn server() -> Server {
    Server::spawn(server_path(), Timeouts::new().with_spawn(LIMIT))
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
        Ok(playing) => {
            let block = Process::new(Samples::new(FRAMES))
                .audio_in(&inputs)
                .audio_out(&mut outputs);
            playing
                .process_deadline(block, Instant::now() + LIMIT, &mut out)
                .expect("a block");
            Ok(())
        }
        Err(gap) => {
            let away = gap.away();
            gap.fill(&mut outputs);
            Err(away)
        }
    }
}

fn install<P: Instance>(slot: &mut PluginSlot<P>, plugin: P) {
    let call = slot
        .install(plugin)
        .unwrap_or_else(|refused| panic!("{refused}"));
    slot.wait(call).expect("installed");
}

fn saved_value<P: Instance>(slot: &mut PluginSlot<P>, param: u32) -> f64 {
    let call = slot.save();
    let saved = slot.wait(call).expect("saved");
    let found = saved.params.iter().find(|p| p.id == id(param));
    found.expect("a knob").value.get()
}

/// One set for all the slots of servers, with its thread.
fn notifiers() -> &'static Notifiers {
    static NOTIFIERS: LazyLock<Notifiers> = LazyLock::new(|| {
        let (notifiers, tick) = Notifiers::new();
        std::thread::spawn(move || tick.expect("a tick").run());
        notifiers
    });
    &NOTIFIERS
}

fn knob<P: Instance>(slot: &PluginSlot<P>, param: u32, value: f64) {
    slot.params()
        .param(id(param))
        .expect("a knob")
        .store(n(value));
}

/// Load, play, save, and load again elsewhere, with a knob turned before and after the plugin was replaced.
fn a_slot_keeps_its_knobs<P: Instance>(
    mut load: impl FnMut() -> P,
    mut make: impl FnMut(SavedSlot) -> PluginSlot<P>,
    setup: Setup,
) {
    let mut slot = make(SavedSlot::default());
    let mut processor = slot.processor();
    assert_eq!(block(&mut processor, &setup.layout), Err(Away::Empty));
    install(&mut slot, load());
    // It has other parameters than the empty slot had.
    assert_eq!(block(&mut processor, &setup.layout), Err(Away::Stale));
    let mut processor = slot.processor();
    knob(&slot, spec::id::GAIN, 0.25);
    assert!(processor.has_work());
    block(&mut processor, &setup.layout).expect("plays");
    assert_eq!(saved_value(&mut slot, spec::id::GAIN), 0.25);

    // Another instance in its place gets what this one had.
    install(&mut slot, load());
    block(&mut processor, &setup.layout).expect("the processor plays the new one");
    assert_eq!(saved_value(&mut slot, spec::id::GAIN), 0.25);

    let call = slot.save();
    let saved = slot.wait(call).expect("saved");
    let mut again = make(saved.clone());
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
    assert_eq!(block(&mut processor, &setup.layout), Err(Away::Stale));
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
    let mut slot =
        PluginSlot::<(tutti_plugin_client::Plugin, Reports)>::new(setup.clone(), notifiers());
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
        let (notifiers, tick) = Notifiers::new();
        std::thread::spawn(move || tick.expect("a tick").run());
        let (mut slot, host) =
            PluginSlot::<host::Plugin>::in_process(setup.clone(), &notifiers, test_host());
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

type Served = (tutti_plugin_client::Plugin, Reports);

/// The state with which the test plugin writes its `Gain` in effect, in dB, to every output sample.
fn level() -> State {
    State::new(transcript::encode(&Saved {
        word: spec::script::LEVEL,
        values: [0.5, 0.0, 0.0, 0.0, 0.0, 0.5],
        ..Saved::default()
    }))
}

/// The first channel of the main output of one block.
fn heard<P: Instance>(processor: &mut SlotProcessor<P, f32>, layout: &Layout) -> Vec<f32> {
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
    let playing = processor.try_begin().expect("a plugin");
    let block = Process::new(Samples::new(FRAMES))
        .audio_in(&inputs)
        .audio_out(&mut outputs);
    playing
        .process_deadline(block, Instant::now() + LIMIT, &mut out)
        .expect("a block");
    audio[0].0[..FRAMES].to_vec()
}

/// The plugin's server ends after the plugin has answered the save of an install, and before the slot has looked.
fn a_server_that_ends_during_an_install_is_said() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&server, &files, Format::Clap));
    while slot.try_next_event().is_some() {}
    let next = in_server(&server, &files, Format::Clap);
    let call = slot.install(next).map_err(|_| ()).expect("asked");
    // Long enough for an answer of the test plugin to be there.
    let answered = || std::thread::sleep(Duration::from_millis(200));
    answered();
    // This look asks the old one for its state.
    while slot.try_next_event().is_some() {}
    answered();
    server.kill();
    answered();
    assert!(slot.wait(call).is_err(), "the new one's server ended too");
    let mut is_said = false;
    while let Some(event) = slot.try_next_event() {
        is_said |= matches!(event, SlotEvent::Ended(_));
    }
    assert!(is_said, "the end was not said");
    assert!(slot.instance_mut().is_none(), "a dead plugin is kept");
}

fn a_restore_with_no_plugin_keeps_the_knobs() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let server = server();
    let mut first = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut first, in_server(&server, &files, Format::Clap));
    let call = first.save();
    first.wait(call).expect("saved");
    // Turned after the save: it goes over the state.
    knob(&first, spec::id::GAIN, 0.75);
    let saved = first.to_saved();

    let mut slot = PluginSlot::<Served>::new(setup, notifiers());
    let call = slot.restore(&saved).expect("asked");
    slot.wait(call).expect("restored");
    let again = slot.to_saved();
    assert_eq!(again.params, saved.params);
    assert_eq!(again.activation, saved.activation);
    install(&mut slot, in_server(&server, &files, Format::Clap));
    assert_eq!(saved_value(&mut slot, spec::id::GAIN), 0.75);
}

/// With no plugin, a slot restored is the slot `from_saved` makes of the same save, whatever the
/// save holds and whatever the slot had.
fn a_restore_with_no_plugin_is_from_saved<P: Instance>(
    mut load: impl FnMut() -> P,
    mut make: impl FnMut(SavedSlot) -> PluginSlot<P>,
) {
    let mut first = make(SavedSlot::default());
    install(&mut first, load());
    knob(&first, spec::id::GAIN, 0.25);
    let call = first.save();
    let full = first.wait(call).expect("saved");
    let gain = SavedParam {
        id: id(spec::id::GAIN),
        name: String::new(),
        value: n(0.125),
        is_newer: false,
    };
    let knobs_alone = SavedSlot {
        params: vec![gain],
        ..SavedSlot::default()
    };
    let knobs = |slot: &PluginSlot<P>| -> Vec<Option<Normalized>> {
        let value = |p: &SavedParam| slot.params().param(p.id).map(|k| k.load());
        full.params.iter().map(value).collect()
    };
    for saved in [SavedSlot::default(), knobs_alone, full.clone()] {
        // A slot with a past: a state, knobs, and one turned while it has no plugin.
        let mut slot = make(SavedSlot::default());
        install(&mut slot, load());
        let call = slot.remove().expect("asked");
        slot.wait(call).expect("removed");
        knob(&slot, spec::id::GAIN, 0.75);
        while slot.try_next_event().is_some() {}
        let call = slot.restore(&saved).expect("asked");
        slot.wait(call).expect("restored");
        let mut fresh = make(saved.clone());
        assert_eq!(slot.to_saved(), fresh.to_saved());
        assert_eq!(knobs(&slot), knobs(&fresh));
        let mut said = std::iter::from_fn(|| slot.try_next_event());
        let is_said = said.any(|event| matches!(event, SlotEvent::ParamsReplaced));
        assert_eq!(is_said, saved.params.len() != full.params.len());
        // The next plugin is given the same by both.
        let mut given = |slot: &mut PluginSlot<P>| {
            install(slot, load());
            let call = slot.save();
            slot.wait(call).expect("saved").params
        };
        assert_eq!(given(&mut slot), given(&mut fresh));
    }
}

/// A save with no state gives the plugin every knob value it names, also one no state would go
/// under, and leaves the other knobs as the plugin has them.
fn a_restore_of_no_state_gives_every_knob<P: Instance>(
    mut load: impl FnMut() -> P,
    mut make: impl FnMut(SavedSlot) -> PluginSlot<P>,
) {
    let mut slot = make(SavedSlot::default());
    install(&mut slot, load());
    knob(&slot, spec::id::GAIN, 0.75);
    knob(&slot, spec::id::MODE, 1.0);
    assert_eq!(saved_value(&mut slot, spec::id::GAIN), 0.75);
    let saved = SavedSlot {
        params: vec![SavedParam {
            id: id(spec::id::GAIN),
            name: String::new(),
            value: n(0.125),
            is_newer: false,
        }],
        ..SavedSlot::default()
    };
    let call = slot.restore(&saved).expect("asked");
    assert!(slot.wait(call).expect("restored").is_empty());
    assert_eq!(saved_value(&mut slot, spec::id::GAIN), 0.125);
    let mut said = std::iter::from_fn(|| slot.try_next_event());
    assert!(!said.any(|event| matches!(event, SlotEvent::Refused(..))));
    assert_eq!(saved_value(&mut slot, spec::id::MODE), 1.0);
}

/// With no state, the values are all a save has: the next plugin gets each of them, marked newer
/// or not, and none it takes no value of is said to be refused.
fn a_save_with_no_state_gives_the_next_plugin_every_knob<P: Instance>(
    mut load: impl FnMut() -> P,
    mut make: impl FnMut(SavedSlot) -> PluginSlot<P>,
) {
    let mut first = make(SavedSlot::default());
    install(&mut first, load());
    let mut saved = first.to_saved();
    assert!(saved.state.is_none(), "nothing asked for a state");
    for param in &mut saved.params {
        param.is_newer = false;
        if param.id == id(spec::id::GAIN) {
            param.value = n(0.125);
        }
    }
    let mut from_saved = make(saved.clone());
    let mut restored = make(SavedSlot::default());
    let call = restored.restore(&saved).expect("asked");
    restored.wait(call).expect("restored");
    for slot in [&mut from_saved, &mut restored] {
        install(slot, load());
        assert_eq!(saved_value(slot, spec::id::GAIN), 0.125);
        let mut said = std::iter::from_fn(|| slot.try_next_event());
        let refused = said.find(|event| matches!(event, SlotEvent::Refused(..)));
        assert!(refused.is_none(), "{refused:?}");
    }
}

/// A VST 3 plugin in a server gets a value through its controller, on the server's main thread.
fn the_first_block_has_the_knobs() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Vst3);
    let server = server();
    for round in 0..20 {
        let saved = SavedSlot {
            state: Some(level()),
            params: vec![SavedParam {
                id: id(spec::id::GAIN),
                name: String::new(),
                value: n(0.5),
                is_newer: false,
            }],
            ..SavedSlot::default()
        };
        let mut slot = PluginSlot::<Served>::from_saved(saved, setup.clone(), notifiers());
        knob(&slot, spec::id::GAIN, 0.25);
        install(&mut slot, in_server(&server, &files, Format::Vst3));
        let mut processor = slot.processor();
        // Nothing was heard from the place yet, so its first block is whole, at the knob's -9 dB.
        assert_eq!(
            heard(&mut processor, &setup.layout),
            vec![-9.0; FRAMES],
            "round {round}"
        );
    }
}

/// Runs what is a mistake of the caller's, and says so.
pub(crate) fn panics_saying(says: &str, run: impl FnOnce()) {
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
    let payload = caught.expect_err("it did not panic");
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied());
    assert!(
        message.is_some_and(|message| message.contains(says)),
        "{message:?}"
    );
}

fn a_slot_does_not_take_the_answer_of_another_slots_call() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let server = server();
    let mut a = PluginSlot::<Served>::new(setup.clone(), notifiers());
    let mut b = PluginSlot::<Served>::new(setup, notifiers());
    install(&mut a, in_server(&server, &files, Format::Clap));
    install(&mut b, in_server(&server, &files, Format::Clap));
    let of_a = a.save();
    let of_b = b.save();
    assert_ne!(of_a.id(), of_b.id());
    panics_saying("wait: a call of another slot", || {
        let _ = b.wait(of_a);
    });
    // The event says which call; its answer is still to be had, once.
    let mut call = of_b;
    let start = Instant::now();
    while let Err(error) = b.try_wait(&mut call) {
        assert!(matches!(error, TryWaitError::Pending), "{error}");
        assert!(start.elapsed() < LIMIT, "never answered");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        std::iter::from_fn(|| b.try_next_event())
            .all(|event| !matches!(event, SlotEvent::Answered { .. })),
        "the answer was taken"
    );
}

fn install_takes_the_same_plugin_only() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&server, &files, Format::Clap));
    knob(&slot, spec::id::GAIN, 0.25);
    let other = in_server(&server, &files, Format::Vst3);
    let expected = slot
        .to_saved()
        .plugin
        .expect("the saved slot names its plugin");
    let refused = slot.install(other).expect_err("another plugin was taken");
    assert_eq!(refused.kind(), ErrorKind::InvalidInput);
    assert!(
        matches!(&refused, InstallError::OtherPlugin { expected: named, .. } if *named == expected)
    );
    let other = refused.into_plugin();

    // What was saved of it is not for a slot of another, and the other way round.
    let first = slot.to_saved();
    let mut processor = slot.processor();
    let call = slot.replace(other, setup.clone()).expect("asked");
    slot.wait(call).expect("replaced");
    assert_eq!(block(&mut processor, &setup.layout), Err(Away::Stale));
    let second = slot.to_saved();
    assert_ne!(second.plugin, first.plugin);
    let gain = second.params.iter().find(|p| p.id == id(spec::id::GAIN));
    assert_eq!(
        gain.map(|p| p.value),
        Some(n(0.5)),
        "its own, not the last one's"
    );
    let error = slot.restore(&first).expect_err("saved of another plugin");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    let mut named = PluginSlot::<Served>::from_saved(first, setup, notifiers());
    let clap = in_server(&server, &files, Format::Vst3);
    assert!(
        named.install(clap).is_err(),
        "the save names another plugin"
    );
}

/// A replacement that fails leaves the one that plays, with its knobs.
fn a_replacement_that_fails_keeps_the_old_one() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&server, &files, Format::Clap));
    knob(&slot, spec::id::GAIN, 0.25);
    let mut processor = slot.processor();
    let other = in_server(&server, &files, Format::Vst3);
    let none = Layout::default_for(&tutti_plugin_types::Ports::default());
    let wrong = Setup::new(SampleRate::HZ_44100, setup.max_block, none);
    let call = slot.replace(other, wrong).expect("asked");
    assert!(
        slot.wait(call).is_err(),
        "a layout the plugin does not take"
    );
    block(&mut processor, &setup.layout).expect("the old one plays on");
    assert_eq!(saved_value(&mut slot, spec::id::GAIN), 0.25);
}

/// The fault plugin has no bypass parameter: the slot asks it for the bypass instead of turning a
/// knob, as it takes the place of one that has the knob.
fn a_replacement_with_no_bypass_knob_is_taken() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    let mut first = in_server(&server, &files, Format::Clap);
    // With this in its state at its activation, the test plugin's `Mode` is its bypass.
    let flagged = f64::from(spec::trigger::EXTRA_FLAGS) / 255.0;
    let state = State::new(transcript::encode(&Saved {
        values: [0.5, 0.0, 0.0, 0.0, flagged, 0.5],
        ..Saved::default()
    }));
    first
        .0
        .restore(&state, StatePurpose::Project)
        .wait()
        .expect("restored");
    install(&mut slot, first);
    // A mode in which it makes an instance: it waits for a file that is there already.
    let there = files.file(Format::Clap);
    let fault = PluginFiles::fault(&format!("wait-in-process({})", there.display()));
    let id = PluginId::Clap(ClapId::new("tutti.fault".to_owned()).expect("an id"));
    let source = PluginSource::new(fault.file(Format::Clap)).with_id(id);
    let mut other = server
        .load(source, &test_host())
        .wait()
        .expect("the fault plugin loads");
    let mut theirs = setup.clone();
    theirs.layout = Layout::default_for(&other.0.ports().wait().expect("ports"));
    let call = slot.replace(other, theirs).expect("asked");
    slot.wait(call).expect("replaced");
}

fn a_driven_knob_stays_as_the_app_set_it() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&server, &files, Format::Clap));
    let mut processor = slot.processor();
    slot.set_driven(&[id(spec::id::GAIN)]);
    knob(&slot, spec::id::GAIN, 0.25);
    block(&mut processor, &setup.layout).expect("plays");
    // What the app pushes goes over the knob in the plugin, and not in the knob.
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let mut playing = processor.try_begin().expect("a plugin");
            let change = ParamChange {
                id: id(spec::id::GAIN),
                value: n(0.875),
            };
            playing
                .push_param(Timed::new(Samples::ZERO, change))
                .expect("taken");
        });
        audio.join().expect("pushed");
    });
    block(&mut processor, &setup.layout).expect("plays");
    assert_eq!(saved_value(&mut slot, spec::id::GAIN), 0.25);
    let saved = slot.to_saved();
    let gain = saved.params.iter().find(|p| p.id == id(spec::id::GAIN));
    assert_eq!(gain.map(|p| (p.value, p.is_newer)), Some((n(0.25), true)));
}

fn a_state_is_given_under_the_knobs() {
    let files = PluginFiles::new();
    let setup = setup(&files, Format::Clap);
    let server = server();
    let mut original = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut original, in_server(&server, &files, Format::Clap));
    knob(&original, spec::id::GAIN, 0.75);
    let call = original.save();
    let saved = original.wait(call).expect("saved");

    let mut copy = PluginSlot::<Served>::from_saved(original.to_saved(), setup, notifiers());
    knob(&copy, spec::id::GAIN, 0.25);
    copy.restore_under_knobs(&saved).expect("no plugin yet");
    install(&mut copy, in_server(&server, &files, Format::Clap));
    assert_eq!(saved_value(&mut copy, spec::id::GAIN), 0.25);
    let error = copy.restore_under_knobs(&saved).expect_err("loaded");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
}

fn main() {
    let mut trials = Vec::new();
    let mut trial = |name: &str, run: Box<dyn FnOnce() + Send>| {
        trials.push(Trial::test(name, move || {
            run();
            Ok(())
        }));
    };
    width::trials(&mut trial);
    for format in [Format::Clap, Format::Vst3] {
        trial(
            &format!("{format}::a_slot_keeps_its_knobs"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = setup(&files, format);
                let (notifiers, tick) = Notifiers::new();
                std::thread::spawn(move || tick.expect("a tick").run());
                let make = |saved| {
                    let setup = setup.clone();
                    PluginSlot::in_process_from_saved(saved, setup, &notifiers, test_host()).0
                };
                let load = || in_process(&files, format, &test_host());
                a_slot_keeps_its_knobs(load, make, setup.clone());
            }),
        );
        trial(
            &format!("{format}::a_restore_with_no_plugin_is_from_saved"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = setup(&files, format);
                let (notifiers, tick) = Notifiers::new();
                std::thread::spawn(move || tick.expect("a tick").run());
                let make = |saved| {
                    let setup = setup.clone();
                    PluginSlot::in_process_from_saved(saved, setup, &notifiers, test_host()).0
                };
                let load = || in_process(&files, format, &test_host());
                a_restore_with_no_plugin_is_from_saved(load, make);
            }),
        );
        trial(
            &format!("{format}::a_restore_of_no_state_gives_every_knob"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = setup(&files, format);
                let (notifiers, tick) = Notifiers::new();
                std::thread::spawn(move || tick.expect("a tick").run());
                let make = |saved| {
                    let setup = setup.clone();
                    PluginSlot::in_process_from_saved(saved, setup, &notifiers, test_host()).0
                };
                let load = || in_process(&files, format, &test_host());
                a_restore_of_no_state_gives_every_knob(load, make);
            }),
        );
        trial(
            &format!("{format}::a_save_with_no_state_gives_the_next_plugin_every_knob"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = setup(&files, format);
                let (notifiers, tick) = Notifiers::new();
                std::thread::spawn(move || tick.expect("a tick").run());
                let make = |saved| {
                    let setup = setup.clone();
                    PluginSlot::in_process_from_saved(saved, setup, &notifiers, test_host()).0
                };
                let load = || in_process(&files, format, &test_host());
                a_save_with_no_state_gives_the_next_plugin_every_knob(load, make);
            }),
        );
        trial(
            &format!("{format}::server::a_restore_with_no_plugin_is_from_saved"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = setup(&files, format);
                let server = server();
                let make =
                    |saved| PluginSlot::<Served>::from_saved(saved, setup.clone(), notifiers());
                let load = || in_server(&server, &files, format);
                a_restore_with_no_plugin_is_from_saved(load, make);
            }),
        );
        trial(
            &format!("{format}::server::a_restore_of_no_state_gives_every_knob"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = setup(&files, format);
                let server = server();
                let make =
                    |saved| PluginSlot::<Served>::from_saved(saved, setup.clone(), notifiers());
                let load = || in_server(&server, &files, format);
                a_restore_of_no_state_gives_every_knob(load, make);
            }),
        );
        trial(
            &format!("{format}::server::a_save_with_no_state_gives_the_next_plugin_every_knob"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = setup(&files, format);
                let server = server();
                let make =
                    |saved| PluginSlot::<Served>::from_saved(saved, setup.clone(), notifiers());
                let load = || in_server(&server, &files, format);
                a_save_with_no_state_gives_the_next_plugin_every_knob(load, make);
            }),
        );
        trial(
            &format!("{format}::server::a_slot_keeps_its_knobs"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = setup(&files, format);
                let server = server();
                let make =
                    |saved| PluginSlot::<Served>::from_saved(saved, setup.clone(), notifiers());
                let load = || in_server(&server, &files, format);
                a_slot_keeps_its_knobs(load, make, setup.clone());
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
        "server::a_server_that_ends_during_an_install_is_said",
        Box::new(a_server_that_ends_during_an_install_is_said),
    );
    trial(
        "server::a_restore_with_no_plugin_keeps_the_knobs",
        Box::new(a_restore_with_no_plugin_keeps_the_knobs),
    );
    trial(
        "server::the_first_block_has_the_knobs",
        Box::new(the_first_block_has_the_knobs),
    );
    trial(
        "server::a_slot_does_not_take_the_answer_of_another_slots_call",
        Box::new(a_slot_does_not_take_the_answer_of_another_slots_call),
    );
    trial(
        "server::install_takes_the_same_plugin_only",
        Box::new(install_takes_the_same_plugin_only),
    );

    // Over each hosting: in this process and in a server, CLAP and VST 3.
    macro_rules! over_hostings {
        ($test:ident) => {
            for format in [Format::Clap, Format::Vst3] {
                trial(
                    &format!("{format}::{}", stringify!($test)),
                    Box::new(move || {
                        let files = PluginFiles::new();
                        let setup = setup(&files, format);
                        let (notifiers, tick) = Notifiers::new();
                        std::thread::spawn(move || tick.expect("a tick").run());
                        let slot = PluginSlot::in_process(setup.clone(), &notifiers, test_host()).0;
                        let load = || in_process(&files, format, &test_host());
                        turns::$test(slot, load, &setup);
                    }),
                );
                trial(
                    &format!("{format}::server::{}", stringify!($test)),
                    Box::new(move || {
                        let files = PluginFiles::new();
                        let setup = setup(&files, format);
                        let server = server();
                        let slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
                        let load = || in_server(&server, &files, format);
                        turns::$test(slot, load, &setup);
                    }),
                );
            }
        };
    }
    macro_rules! session_over_hostings {
        ($test:ident) => {
            session_over_hostings!($test, [Format::Clap, Format::Vst3]);
        };
        ($test:ident, $formats:expr) => {
            for format in $formats {
                trial(
                    &format!("{format}::{}", stringify!($test)),
                    Box::new(move || {
                        let files = PluginFiles::new();
                        let setup = setup(&files, format);
                        let (notifiers, tick) = Notifiers::new();
                        std::thread::spawn(move || tick.expect("a tick").run());
                        let slot = PluginSlot::in_process(setup.clone(), &notifiers, test_host()).0;
                        let load = || in_process(&files, format, &test_host());
                        session::$test(slot, load, &setup);
                    }),
                );
                trial(
                    &format!("{format}::server::{}", stringify!($test)),
                    Box::new(move || {
                        let files = PluginFiles::new();
                        let setup = setup(&files, format);
                        let server = server();
                        let slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
                        let load = || in_server(&server, &files, format);
                        session::$test(slot, load, &setup);
                    }),
                );
            }
        };
    }
    for format in [Format::Clap, Format::Vst3] {
        trial(
            &format!("{format}::ara::a_bound_plugin_stays_in_its_slot"),
            Box::new(move || ara::a_bound_plugin_stays_in_its_slot(format)),
        );
        trial(
            &format!("{format}::server::ara::a_bound_plugin_stays_in_its_slot"),
            Box::new(move || ara::a_bound_plugin_stays_in_its_slot_in_a_server(format)),
        );
    }
    for format in [Format::Clap, Format::Vst3] {
        trial(
            &format!("{format}::random_lives"),
            Box::new(move || lives::in_process_lives(format)),
        );
        trial(
            &format!("{format}::server::random_lives"),
            Box::new(move || lives::server_lives(format)),
        );
    }
    macro_rules! loading_over_hostings {
        ($test:ident) => {
            for format in [Format::Clap, Format::Vst3] {
                trial(
                    &format!("{format}::{}", stringify!($test)),
                    Box::new(move || {
                        let files = PluginFiles::new();
                        let mut setup = setup(&files, format);
                        setup.layout = Layout::default();
                        let (notifiers, tick) = Notifiers::new();
                        std::thread::spawn(move || tick.expect("a tick").run());
                        let slot = PluginSlot::in_process(setup, &notifiers, test_host()).0;
                        let load = |source| {
                            let main = MainThreadMarker::new().expect("a trial's main thread");
                            host::Plugin::load(source, &test_host(), main)
                        };
                        loading::$test(slot, load, &files, format);
                    }),
                );
                trial(
                    &format!("{format}::server::{}", stringify!($test)),
                    Box::new(move || {
                        let files = PluginFiles::new();
                        let mut setup = setup(&files, format);
                        setup.layout = Layout::default();
                        let slot = PluginSlot::<Served>::new(setup, notifiers());
                        let load = |source| {
                            let timeouts = Timeouts::new().with_spawn(LIMIT).with_load(LIMIT);
                            tutti_plugin_client::load(server_path(), source, &test_host(), timeouts)
                        };
                        loading::$test(slot, load, &files, format);
                    }),
                );
            }
        };
    }
    loading_over_hostings!(a_load_plays_with_the_default_layout);
    loading_over_hostings!(a_load_that_fails_is_its_answer);
    loading_over_hostings!(a_going_plugin_ends_its_gestures);
    #[cfg(target_os = "macos")]
    trial(
        "au::a_wait_for_the_load_of_an_audio_unit_ends",
        Box::new(loading::a_wait_for_the_load_of_an_audio_unit_ends),
    );
    trial(
        "server::a_wait_for_a_load_of_this_thread_is_refused",
        Box::new(loading::a_wait_for_a_load_of_this_thread_is_refused),
    );
    for format in [Format::Clap, Format::Vst3] {
        trial(
            &format!("{format}::a_load_follows_a_remove"),
            Box::new(move || loading::a_load_follows_a_remove(format)),
        );
        trial(
            &format!("{format}::status_wakes_for_what_it_finds"),
            Box::new(move || loading::status_wakes_for_what_it_finds(format)),
        );
        trial(
            &format!("{format}::server::a_load_follows_a_move_that_its_server_ends"),
            Box::new(move || loading::a_load_follows_a_move_that_its_server_ends(format)),
        );
        trial(
            &format!("{format}::server::an_ended_plugin_ends_its_gestures"),
            Box::new(move || loading::an_ended_plugin_ends_its_gestures(format)),
        );
        trial(
            &format!("{format}::server::a_dropped_load_stops"),
            Box::new(move || loading::a_dropped_load_stops(format)),
        );
        for (name, then) in [
            ("configure", loading::WaitingMove::Configure),
            ("remove", loading::WaitingMove::Remove),
            ("restore", loading::WaitingMove::Restore),
        ] {
            trial(
                &format!("{format}::server::a_server_that_ends_before_a_{name}_ends_it"),
                Box::new(move || loading::a_server_that_ends_before_a_move_ends_it(format, then)),
            );
        }
        trial(
            &format!("{format}::server::a_server_that_ends_before_an_install_leaves_it"),
            Box::new(move || loading::a_server_that_ends_before_an_install_leaves_it(format)),
        );
        trial(
            &format!("{format}::server::a_wait_that_would_hang_on_a_load_is_refused"),
            Box::new(move || loading::a_wait_that_would_hang_on_a_load_is_refused(format)),
        );
        trial(
            &format!("{format}::server::a_load_of_this_thread_that_is_there_at_once_is_waited_for"),
            Box::new(move || {
                loading::a_load_of_this_thread_that_is_there_at_once_is_waited_for(format)
            }),
        );
        trial(
            &format!("{format}::server::a_load_follows_a_move"),
            Box::new(move || loading::a_load_follows_a_move(format)),
        );
        trial(
            &format!("{format}::server::a_save_during_a_load_is_answered_at_once"),
            Box::new(move || loading::a_save_during_a_load_is_answered_at_once(format)),
        );
        trial(
            &format!("{format}::server::an_ended_server_is_seen_before_its_report"),
            Box::new(move || loading::an_ended_server_is_seen_before_its_report(format)),
        );
        trial(
            &format!("{format}::server::a_replacement_says_the_window_closed"),
            Box::new(move || loading::a_replacement_says_the_window_closed(format)),
        );
    }
    session_over_hostings!(the_node_epoch_changes_when_a_node_no_longer_fits);
    session_over_hostings!(a_knob_gives_the_plugin_another_latency);
    session_over_hostings!(a_restart_asked_beside_another_reason_is_one_restart);
    session_over_hostings!(a_plugin_that_asks_with_each_activation_plays_between);
    session_over_hostings!(restarts_asked_soon_after_one_are_done_once);
    session_over_hostings!(a_restart_asked_as_a_replacement_fails_is_done);
    session_over_hostings!(a_restart_asked_after_a_configure_is_done_at_once);
    // VST 3 only: its controller asks for the restart as it is told the value. A CLAP plugin asks once a block or a
    // flush has given it the value, which it then has as it is activated.
    session_over_hostings!(
        a_knob_turned_with_no_block_is_what_the_plugin_restarts_with,
        [Format::Vst3]
    );
    session_over_hostings!(a_kept_restart_is_started_when_asked);
    session_over_hostings!(a_restart_done_within_the_call_wakes);
    // VST 3 in this process only: there the controller has asked as the call returns.
    trial(
        "vst3::a_restart_not_yet_looked_at_is_started",
        Box::new(|| {
            let files = PluginFiles::new();
            let setup = setup(&files, Format::Vst3);
            let (notifiers, tick) = Notifiers::new();
            std::thread::spawn(move || tick.expect("a tick").run());
            let slot = PluginSlot::in_process(setup.clone(), &notifiers, test_host()).0;
            let load = || in_process(&files, Format::Vst3, &test_host());
            session::a_restart_not_yet_looked_at_is_started(slot, load, &setup);
        }),
    );
    session_over_hostings!(a_restart_asked_by_a_started_one_is_kept);
    session_over_hostings!(a_save_during_a_move_is_answered_after_it);
    session_over_hostings!(names_are_there_with_the_plugin);
    session_over_hostings!(the_bypass_and_the_track_are_saved);
    session_over_hostings!(a_bypass_knob_turned_with_no_plugin_is_what_is_saved);
    session_over_hostings!(an_empty_slot_with_a_processor_needs_no_block);
    session_over_hostings!(polling_for_events_answers_every_call);
    for format in [Format::Clap, Format::Vst3] {
        trial(
            &format!("{format}::server::a_save_outlives_the_server_of_the_plugin_before"),
            Box::new(move || session::a_save_outlives_the_server_of_the_plugin_before(format)),
        );
        trial(
            &format!("{format}::server::a_value_set_after_a_restart_is_not_lost"),
            Box::new(move || session::a_value_set_after_a_restart_is_not_lost(format)),
        );
        trial(
            &format!("{format}::server::a_save_of_a_dead_server_fails_with_what_is_known"),
            Box::new(move || session::a_save_of_a_dead_server_fails_with_what_is_known(format)),
        );
        #[cfg(target_os = "linux")]
        trial(
            &format!("{format}::server::a_save_of_a_hung_server_fails"),
            Box::new(move || session::a_save_of_a_hung_server_fails(format)),
        );
        trial(
            &format!("{format}::server::load_gives_a_server_and_a_plugin"),
            Box::new(move || session::load_gives_a_server_and_a_plugin(format)),
        );
    }
    trial(
        "server::a_save_is_not_waited_for_beside_a_block",
        Box::new(session::a_save_is_not_waited_for_beside_a_block),
    );
    trial(
        "clap::server::changed_information_has_the_values_read_again",
        Box::new(|| session::changed_information_has_the_values_read_again(Format::Clap)),
    );
    trial(
        "clap::a_gone_plugins_new_names_are_not_told",
        Box::new(session::a_gone_plugins_new_names_are_not_told),
    );
    trial(
        "server::a_saved_slot_has_the_names",
        Box::new(session::a_saved_slot_has_the_names),
    );
    trial(
        "server::a_saved_bypass_and_track_reach_a_new_slot",
        Box::new(session::a_saved_bypass_and_track_reach_a_new_slot),
    );
    #[cfg(target_os = "linux")]
    trial(
        "server::a_load_that_fails_leaves_no_server",
        Box::new(session::a_load_that_fails_leaves_no_server),
    );
    over_hostings!(a_knob_no_block_has_played_is_saved);
    over_hostings!(a_waiting_value_of_no_parameter_does_not_fail_the_install);
    over_hostings!(events_that_are_not_taken_are_merged);
    over_hostings!(events_of_a_busy_gap_reach_the_plugin);
    over_hostings!(blocks_that_never_fit_end_at_full);
    over_hostings!(one_frame_goes_as_pushed);
    over_hostings!(events_left_by_a_processor_end_the_notes);
    over_hostings!(a_gap_sees_the_notes_end_before_it_takes_a_note);
    over_hostings!(a_late_gap_does_not_hide_that_notes_sound);
    over_hostings!(a_plugin_activated_again_is_at_rest);
    over_hostings!(a_first_block_allocates_nothing);
    trial(
        "clap::events_left_by_a_processor_lift_the_pedals",
        Box::new(|| {
            let files = PluginFiles::new();
            let setup = setup(&files, Format::Clap);
            let slot = PluginSlot::in_process(setup.clone(), notifiers(), test_host()).0;
            let load = || in_process(&files, Format::Clap, &test_host());
            turns::events_left_by_a_processor_lift_the_pedals(slot, load, &setup);
        }),
    );
    trial(
        "clap::a_plugin_activated_again_has_its_pedals_up",
        Box::new(|| {
            let files = PluginFiles::new();
            let setup = setup(&files, Format::Clap);
            let slot = PluginSlot::in_process(setup.clone(), notifiers(), test_host()).0;
            let load = || in_process(&files, Format::Clap, &test_host());
            turns::a_plugin_activated_again_has_its_pedals_up(slot, load, &setup);
        }),
    );
    trial(
        "clap::a_pedal_up_that_never_arrived_is_not_believed",
        Box::new(|| {
            let files = PluginFiles::new();
            let setup = setup(&files, Format::Clap);
            let slot = PluginSlot::in_process(setup.clone(), notifiers(), test_host()).0;
            let load = || in_process(&files, Format::Clap, &test_host());
            turns::a_pedal_up_that_never_arrived_is_not_believed(slot, load, &setup);
        }),
    );
    trial(
        "clap::server::a_pedal_up_that_never_arrived_is_not_believed",
        Box::new(|| {
            let files = PluginFiles::new();
            let setup = setup(&files, Format::Clap);
            let server = server();
            let slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
            let load = || in_server(&server, &files, Format::Clap);
            turns::a_pedal_up_that_never_arrived_is_not_believed(slot, load, &setup);
        }),
    );
    trial(
        "clap::a_pedal_pushed_after_the_activation_stays_down",
        Box::new(|| {
            let files = PluginFiles::new();
            let setup = setup(&files, Format::Clap);
            let slot = PluginSlot::in_process(setup.clone(), notifiers(), test_host()).0;
            let load = || in_process(&files, Format::Clap, &test_host());
            turns::a_pedal_pushed_after_the_activation_stays_down(slot, load, &setup);
        }),
    );
    trial(
        "clap::end_notes_lifts_the_pedals",
        Box::new(|| {
            let files = PluginFiles::new();
            let setup = setup(&files, Format::Clap);
            let slot = PluginSlot::in_process(setup.clone(), notifiers(), test_host()).0;
            let load = || in_process(&files, Format::Clap, &test_host());
            turns::end_notes_lifts_the_pedals(slot, load, &setup);
        }),
    );
    trial(
        "clap::a_pedal_up_of_a_busy_gap_arrives",
        Box::new(|| {
            let files = PluginFiles::new();
            let setup = setup(&files, Format::Clap);
            let slot = PluginSlot::in_process(setup.clone(), notifiers(), test_host()).0;
            let load = || in_process(&files, Format::Clap, &test_host());
            turns::a_pedal_up_of_a_busy_gap_arrives(slot, load, &setup);
        }),
    );
    #[cfg(target_os = "linux")]
    for format in [Format::Clap, Format::Vst3] {
        trial(
            &format!("{format}::server::late_blocks_do_not_end_the_notes"),
            Box::new(move || turns::late_blocks_do_not_end_the_notes(format)),
        );
        trial(
            &format!("{format}::server::a_late_block_that_fails_resets"),
            Box::new(move || turns::a_late_block_that_fails_resets(format)),
        );
        trial(
            &format!("{format}::server::a_late_failure_is_read_as_a_block_begins"),
            Box::new(move || turns::a_late_failure_is_read_as_a_block_begins(format)),
        );
    }
    for format in [Format::Clap, Format::Vst3] {
        trial(
            &format!("{format}::server::a_knob_turned_after_a_save_reaches_the_next_instance"),
            Box::new(move || turns::a_knob_turned_after_a_save_reaches_the_next_instance(format)),
        );
        trial(
            &format!("{format}::server::every_call_is_answered_when_the_server_ends"),
            Box::new(move || turns::every_call_is_answered_when_the_server_ends(format)),
        );
        #[cfg(target_os = "linux")]
        trial(
            &format!("{format}::server::a_stopped_server_holds_nobody_up"),
            Box::new(move || turns::a_stopped_server_holds_nobody_up(format)),
        );
    }
    over_hostings!(a_knob_turned_while_a_block_runs_wins);
    over_hostings!(a_reading_from_before_a_block_does_not_undo_its_turn);
    over_hostings!(a_value_the_plugin_changes_in_its_block_is_read_after_it);
    over_hostings!(a_reading_asked_before_a_block_took_a_turn_does_not_undo_it);
    over_hostings!(a_later_turn_wins_over_a_set_not_yet_answered);
    over_hostings!(an_app_that_turns_a_knob_without_pause_reaches_the_plugin);
    over_hostings!(the_knob_and_the_plugin_agree_after_both_move);
    over_hostings!(a_knob_outlasts_the_plugin_being_activated_again);
    over_hostings!(a_dropped_block_leaves_nothing_for_the_next);
    over_hostings!(a_restore_goes_over_what_a_block_has);
    over_hostings!(a_removed_plugin_leaves_its_knobs);
    over_hostings!(a_refused_block_is_followed_by_good_ones);
    over_hostings!(a_new_processor_goes_on_without_a_fade);
    over_hostings!(end_notes_releases_without_a_cut);
    over_hostings!(a_full_block_has_room_for_a_note_off);
    over_hostings!(a_block_says_what_drives_it_has_to_know);
    for format in [Format::Clap, Format::Vst3] {
        trial(
            &format!("{format}::the_status_of_a_block_follows_the_tail"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = setup(&files, format);
                let slot = PluginSlot::in_process(setup.clone(), notifiers(), test_host()).0;
                let load = || in_process(&files, format, &test_host());
                turns::the_status_of_a_block_follows_the_tail(slot, load, &setup, format);
            }),
        );
        trial(
            &format!("{format}::server::the_status_of_a_block_follows_the_tail"),
            Box::new(move || {
                let files = PluginFiles::new();
                let setup = setup(&files, format);
                let server = server();
                let slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
                let load = || in_server(&server, &files, format);
                turns::the_status_of_a_block_follows_the_tail(slot, load, &setup, format);
            }),
        );
    }
    trial(
        "clap::what_a_plugin_asks_for_is_work",
        Box::new(|| {
            let files = PluginFiles::new();
            let setup = setup(&files, Format::Clap);
            let slot = PluginSlot::in_process(setup.clone(), notifiers(), test_host()).0;
            let load = || in_process(&files, Format::Clap, &test_host());
            turns::what_a_plugin_asks_for_is_work(slot, load, &setup);
        }),
    );
    trial(
        "clap::server::what_a_plugin_asks_for_is_work",
        Box::new(|| {
            let files = PluginFiles::new();
            let setup = setup(&files, Format::Clap);
            let server = server();
            let slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
            let load = || in_server(&server, &files, Format::Clap);
            turns::what_a_plugin_asks_for_is_work(slot, load, &setup);
        }),
    );
    over_hostings!(a_block_does_not_stop_the_control_side);
    over_hostings!(the_old_plugin_plays_until_the_new_one_is_ready);
    trial(
        "vst3::server::a_block_that_is_dropped_loses_no_value",
        Box::new(turns::a_block_that_is_dropped_loses_no_value),
    );
    trial(
        "clap::server::the_thread_with_the_block_is_told",
        Box::new(turns::the_thread_with_the_block_is_told),
    );
    trial(
        "clap::server::a_plugin_comes_and_goes_with_a_fade",
        Box::new(turns::a_plugin_comes_and_goes_with_a_fade),
    );

    trial(
        "clap::server::a_restore_goes_over_a_driven_knob_turned_before_it",
        Box::new(turns::a_restore_goes_over_a_driven_knob_turned_before_it),
    );

    trial(
        "clap::server::a_knob_turned_before_an_install_outlasts_the_next_one",
        Box::new(turns::a_knob_turned_before_an_install_outlasts_the_next_one),
    );
    trial(
        "server::the_crate_example_survives_a_crash",
        Box::new(turns::the_crate_example_survives_a_crash),
    );

    trial(
        "server::a_replacement_that_fails_keeps_the_old_one",
        Box::new(a_replacement_that_fails_keeps_the_old_one),
    );
    trial(
        "server::a_replacement_with_no_bypass_knob_is_taken",
        Box::new(a_replacement_with_no_bypass_knob_is_taken),
    );
    trial(
        "server::a_driven_knob_stays_as_the_app_set_it",
        Box::new(a_driven_knob_stays_as_the_app_set_it),
    );
    trial(
        "server::a_state_is_given_under_the_knobs",
        Box::new(a_state_is_given_under_the_knobs),
    );

    let mut arguments = Arguments::from_args();
    // On the main thread, where a plugin in this process is loaded.
    arguments.test_threads = Some(1);
    libtest_mimic::run(&arguments, trials).exit();
}
