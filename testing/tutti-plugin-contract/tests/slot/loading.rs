//! A slot takes a load itself, and says whether its plugin plays, loads, or why it does not.

use std::any::Any;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Wake};

use tutti_plugin_client::Plugin;
use tutti_plugin_contract::Screen;
use tutti_plugin_slot::tutti_plugin_types::{Reply, TrackInfo, hosting};
use tutti_plugin_slot::{Call, Status};

use super::*;

/// A slot that has had no plugin, made with no layout, and what its plugin is to be given.
fn with_no_layout(setup: &Setup) -> Setup {
    let mut setup = setup.clone();
    setup.layout = Layout::default();
    setup
}

/// A gate of the test plugin, at which every activation of `files`'s copy of it waits.
struct Gate {
    shut: PathBuf,
    waiting: PathBuf,
}

impl Gate {
    fn shut(files: &PluginFiles, format: Format) -> Gate {
        let beside = |suffix: &str| {
            let mut path = files.library(format).into_os_string();
            path.push(suffix);
            PathBuf::from(path)
        };
        let gate = Gate {
            shut: beside(".activate-gate"),
            waiting: beside(".activate-waiting"),
        };
        // Left by an activation that waited here before.
        let _ = fs::remove_file(&gate.waiting);
        fs::write(&gate.shut, []).expect("a gate");
        gate
    }

    /// Takes the slot forward until the plugin is at the gate.
    fn await_the_plugin<P: Instance>(&self, slot: &mut PluginSlot<P>) {
        let start = Instant::now();
        while !self.waiting.exists() {
            let _ = slot.try_next_event();
            assert!(start.elapsed() < LIMIT, "the plugin never came to the gate");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn open(&self) {
        fs::remove_file(&self.shut).expect("the gate");
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.shut);
    }
}

/// What the slot says within a while.
fn said_for_a_while<P: Instance>(slot: &mut PluginSlot<P>) -> Vec<SlotEvent> {
    let start = Instant::now();
    let mut said = Vec::new();
    while start.elapsed() < Duration::from_millis(500) {
        said.extend(std::iter::from_fn(|| slot.try_next_event()));
        std::thread::sleep(Duration::from_millis(2));
    }
    said
}

fn has_started(said: &[SlotEvent]) -> bool {
    said.iter()
        .any(|event| matches!(event, SlotEvent::Started { .. }))
}

pub(crate) fn a_load_plays_with_the_default_layout<P: Instance>(
    mut slot: PluginSlot<P>,
    loading: impl Fn(PluginSource) -> Reply<P::Loaded>,
    files: &PluginFiles,
    format: Format,
) {
    assert!(
        matches!(slot.status(), Status::Empty),
        "{:?}",
        slot.status()
    );
    let call = slot.load(loading(source(files, format))).expect("asked");
    let on_its_way = slot.status();
    assert!(
        matches!(on_its_way, Status::Loading | Status::Playing),
        "{on_its_way:?}"
    );
    slot.wait(call).expect("loaded");
    assert!(
        matches!(slot.status(), Status::Playing),
        "{:?}",
        slot.status()
    );
    let activation = slot.activation().expect("activated");
    assert_eq!(activation.layout(), &setup(files, format).layout);
    let said: Vec<_> = std::iter::from_fn(|| slot.try_next_event()).collect();
    assert!(has_started(&said), "{said:?}");
}

pub(crate) fn a_load_that_fails_is_its_answer<P: Instance>(
    mut slot: PluginSlot<P>,
    loading: impl Fn(PluginSource) -> Reply<P::Loaded>,
    files: &PluginFiles,
    format: Format,
) {
    let mut nothing = source(files, format);
    nothing = PluginSource::new(files.dir().join("none.clap"))
        .with_id(nothing.id().expect("an id").clone());
    let call = slot.load(loading(nothing.clone())).expect("asked");
    let error = slot.wait(call).expect_err("no such plugin");
    match slot.status() {
        Status::Failed(why) => assert_eq!(why.kind(), error.kind(), "{why}; {error}"),
        other => panic!("{other:?}"),
    }

    let call = slot.load(loading(source(files, format))).expect("asked");
    slot.wait(call).expect("loaded");
    let _: Vec<_> = std::iter::from_fn(|| slot.try_next_event()).collect();
    let other_format = match format {
        Format::Clap => Format::Vst3,
        _ => Format::Clap,
    };
    let call = slot
        .load(loading(source(files, other_format)))
        .expect("asked");
    let error = slot.wait(call).expect_err("another plugin than the slot's");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert!(
        matches!(slot.status(), Status::Playing),
        "{:?}",
        slot.status()
    );
    let call = slot.load(loading(nothing)).expect("asked");
    slot.wait(call).expect_err("no such plugin");
    assert!(
        matches!(slot.status(), Status::Playing),
        "{:?}",
        slot.status()
    );
    let said: Vec<_> = std::iter::from_fn(|| slot.try_next_event()).collect();
    assert!(
        !said
            .iter()
            .any(|event| matches!(event, SlotEvent::Failed(_) | SlotEvent::Ended(_))),
        "{said:?}"
    );
}

fn load_in_server(
    server: &Path,
    files: &PluginFiles,
    format: Format,
) -> Reply<tutti_plugin_client::Loaded> {
    let timeouts = Timeouts::new().with_spawn(LIMIT).with_load(LIMIT);
    tutti_plugin_client::load(server, source(files, format), &test_host(), timeouts)
}

/// While the plugin is still being loaded, and with an activation under way, over no plugin and
/// over one that plays.
pub(crate) fn a_dropped_load_stops(format: Format) {
    let files = PluginFiles::new();
    let setup = with_no_layout(&setup(&files, format));
    let mut slot = PluginSlot::<Served>::new(setup, notifiers());
    let load = || load_in_server(&server_path(), &files, format);

    // A load that is dropped leaves no reason of one that failed before it.
    let nothing = PluginSource::new(files.dir().join("none.clap"))
        .with_id(source(&files, format).id().expect("an id").clone());
    let timeouts = Timeouts::new().with_spawn(LIMIT).with_load(LIMIT);
    let failing = tutti_plugin_client::load(server_path(), nothing, &test_host(), timeouts);
    let call = slot.load(failing).expect("asked");
    slot.wait(call).expect_err("no such plugin");
    assert!(
        matches!(slot.status(), Status::Failed(_)),
        "{:?}",
        slot.status()
    );

    let call = slot.load(load()).expect("asked");
    assert!(slot.is_moving() && !slot.is_empty());
    let busy = slot.load(load()).expect_err("a load runs");
    assert_eq!(busy.kind(), ErrorKind::Busy);
    let busy = slot.remove().expect_err("a load runs");
    assert_eq!(busy.kind(), ErrorKind::Busy);
    drop(call);
    assert!(!slot.is_moving() && slot.is_empty(), "seen at once");
    assert!(
        matches!(slot.status(), Status::Empty),
        "{:?}",
        slot.status()
    );
    assert!(!has_started(&said_for_a_while(&mut slot)));

    let gate = Gate::shut(&files, format);
    let call = slot.load(load()).expect("asked");
    gate.await_the_plugin(&mut slot);
    drop(call);
    assert!(
        matches!(slot.status(), Status::Empty),
        "{:?}",
        slot.status()
    );
    gate.open();
    assert!(!has_started(&said_for_a_while(&mut slot)));

    let call = slot.load(load()).expect("asked");
    slot.wait(call).expect("loaded");
    let _ = said_for_a_while(&mut slot);
    let gate = Gate::shut(&files, format);
    let call = slot.load(load()).expect("asked");
    gate.await_the_plugin(&mut slot);
    drop(call);
    assert!(
        matches!(slot.status(), Status::Playing),
        "{:?}",
        slot.status()
    );
    assert!(!slot.is_moving());
    gate.open();
    let said = said_for_a_while(&mut slot);
    assert!(!has_started(&said), "{said:?}");
}

/// A plugin that plays can be saved while the next one is loaded.
pub(crate) fn a_save_during_a_load_is_answered_at_once(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let mut slot = PluginSlot::<Served>::new(setup, notifiers());
    let load = || load_in_server(&server_path(), &files, format);
    let call = slot.load(load()).expect("asked");
    slot.wait(call).expect("loaded");
    let loading = slot.load(load()).expect("asked");
    let saving = slot.save();
    slot.wait(saving).expect("saved");
    assert!(slot.is_moving(), "the load still runs");
    slot.wait(loading).expect("loaded again");
}

/// Whether it was woken.
#[derive(Default)]
struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Release);
    }
}

/// The reports of a server held back, and with them what would say that it has ended: a call of
/// a second plugin that is answered at the end runs the host's notify function first, and that one
/// is held. Dropping it lets the reports go on.
struct HeldReports {
    is_held: Arc<AtomicBool>,
    release: mpsc::Sender<()>,
    _activating: Box<dyn Any>,
    _gate: Gate,
    _files: PluginFiles,
}

impl HeldReports {
    /// Readies it in `server`, with the second plugin at a gate.
    fn new(server: &Server, format: Format, setup: &Setup) -> HeldReports {
        let is_held = Arc::new(AtomicBool::new(false));
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        let held = {
            let is_held = Arc::clone(&is_held);
            test_host().with_notify(move || {
                if is_held.load(Ordering::Acquire) {
                    let _ = released.lock().expect("a lock").recv_timeout(LIMIT);
                }
            })
        };
        let files = PluginFiles::new();
        let (other, _reports): (Plugin, Reports) = server
            .load(source(&files, format), &held)
            .wait()
            .expect("loads");
        let gate = Gate::shut(&files, format);
        let activating = other.activate::<f32>(setup.clone());
        let start = Instant::now();
        while !gate.waiting.exists() {
            assert!(start.elapsed() < LIMIT, "the plugin never came to the gate");
            std::thread::sleep(Duration::from_millis(2));
        }
        HeldReports {
            is_held,
            release,
            _activating: Box::new(activating),
            _gate: gate,
            _files: files,
        }
    }

    /// Ends the server, whose end is then known to the client and not reported.
    fn kill(&self, server: &Server) {
        self.is_held.store(true, Ordering::Release);
        server.kill();
    }
}

impl Drop for HeldReports {
    fn drop(&mut self) {
        let _ = self.release.send(());
    }
}

/// With the server's end known to the client and not yet reported.
pub(crate) fn an_ended_server_is_seen_before_its_report(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&server, &files, format));
    let held = HeldReports::new(&server, format, &setup);
    let woken = Arc::new(Woken::default());
    let waker = Waker::from(Arc::clone(&woken));
    let mut context = Context::from_waker(&waker);
    while slot.poll_next_event(&mut context).is_ready() {}
    held.kill(&server);
    let start = Instant::now();
    while slot
        .instance_mut()
        .is_some_and(|controller| controller.server_exit().is_none())
    {
        assert!(start.elapsed() < LIMIT, "the server never ended");
        std::thread::sleep(Duration::from_millis(2));
    }
    woken.0.store(false, Ordering::Release);
    match slot.status() {
        Status::Ended(error) => assert_eq!(error.kind(), ErrorKind::Gone, "{error}"),
        other => panic!("{other:?}"),
    }
    assert!(woken.0.load(Ordering::Acquire), "who polls is woken");
    let said: Vec<_> = std::iter::from_fn(|| slot.try_next_event()).collect();
    assert!(
        said.iter()
            .any(|event| matches!(event, SlotEvent::Ended(_))),
        "{said:?}"
    );
}

/// A move that waits for a block, and which the plugin that plays is to answer.
#[derive(Clone, Copy)]
pub(crate) enum WaitingMove {
    Configure,
    Remove,
    Restore,
}

/// The server ends, not yet reported, while a move waits for the block in its way: the move ends
/// with the plugin, and its call and a save asked during it are answered.
pub(crate) fn a_server_that_ends_before_a_move_ends_it(format: Format, then: WaitingMove) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&server, &files, format));
    let call = slot.save();
    let saved = slot.wait(call).expect("saved");
    let mut processor: SlotProcessor<Served, f32> = slot.processor();
    block(&mut processor, &setup.layout).expect("it plays");
    let held = HeldReports::new(&server, format, &setup);
    // A block that has taken a knob is in the way, which a restore waits for too.
    let knob = slot.params().param(id(0)).expect("a knob");
    knob.store(n(0.25));
    let playing = processor.try_begin().expect("a plugin");

    enum Asked {
        Done(Call<()>),
        Restored(Call<Vec<(ParamId, tutti_plugin_types::Error)>>),
    }
    let asked = match then {
        WaitingMove::Configure => Asked::Done(slot.configure(setup.clone()).expect("asked")),
        WaitingMove::Remove => Asked::Done(slot.remove().expect("asked")),
        WaitingMove::Restore => Asked::Restored(slot.restore(&saved).expect("asked")),
    };
    assert!(slot.is_moving(), "it waits for the block");
    let mut saving = slot.save();
    held.kill(&server);
    let start = Instant::now();
    while matches!(slot.status(), Status::Playing) {
        assert!(start.elapsed() < LIMIT, "the server never ended");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        matches!(slot.status(), Status::Ended(_)),
        "{:?}",
        slot.status()
    );
    assert!(!slot.is_moving());
    let is_answered = match asked {
        Asked::Done(mut call) => !matches!(slot.try_wait(&mut call), Err(TryWaitError::Pending)),
        Asked::Restored(mut call) => {
            !matches!(slot.try_wait(&mut call), Err(TryWaitError::Pending))
        }
    };
    assert!(is_answered, "the move's call");
    assert!(
        matches!(slot.try_wait(&mut saving), Err(TryWaitError::Failed(_))),
        "the save"
    );
    drop(playing);
}

/// The server ends while an install waits for what the plugin that plays was asked before: the
/// install goes on with the new one.
pub(crate) fn a_server_that_ends_before_an_install_leaves_it(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let (first, second) = (server(), server());
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&first, &files, format));
    let next = in_server(&second, &files, format);
    let held = HeldReports::new(&first, format, &setup);
    let mut saving = slot.save();
    let installing = slot
        .install(next)
        .unwrap_or_else(|refused| panic!("{refused}"));
    held.kill(&first);
    let start = Instant::now();
    while slot.is_moving() {
        let _ = slot.status();
        assert!(start.elapsed() < LIMIT, "the install never ended");
        std::thread::sleep(Duration::from_millis(2));
    }
    slot.wait(installing).expect("installed");
    assert!(
        matches!(slot.status(), Status::Playing),
        "{:?}",
        slot.status()
    );
    assert!(
        !matches!(slot.try_wait(&mut saving), Err(TryWaitError::Pending)),
        "the save"
    );
}

/// On a thread that must not block for a load, a wait for one is refused, and does not hang: a
/// wait for the call gives the load up.
pub(crate) fn a_wait_that_would_hang_on_a_load_is_refused(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let mut slot = PluginSlot::<Served>::new(setup, notifiers());
    let load = || load_in_server(&server_path(), &files, format);
    let _never = tutti_plugin_types::hosting::never_block();

    let call = slot.load(load()).expect("asked");
    let error = slot.wait(call).expect_err("this thread never blocks");
    assert_eq!(error.kind(), ErrorKind::WrongThread, "{error}");
    assert!(!slot.is_moving() && slot.is_empty());

    let mut call = slot.load(load()).expect("asked");
    let error = slot
        .wait_while_moving()
        .expect_err("this thread never blocks");
    assert_eq!(error.kind(), ErrorKind::WrongThread, "{error}");
    assert!(slot.is_moving(), "the load goes on");
    let start = Instant::now();
    loop {
        match slot.try_wait(&mut call) {
            Ok(()) => break,
            Err(TryWaitError::Pending) => std::thread::sleep(Duration::from_millis(2)),
            Err(error) => panic!("{error:?}"),
        }
        assert!(start.elapsed() < LIMIT, "never loaded");
    }
}

/// A setup for a slot whose plugin is never to process.
fn for_no_block() -> Setup {
    Setup::new(
        SampleRate::HZ_44100,
        MaxBlock::new(Samples::new(FRAMES)).expect("a block"),
        Layout::default(),
    )
}

/// A load that comes only while this thread's run loop turns, and so not while it waits: the wait
/// is refused. No plugin and no server is behind it.
pub(crate) fn a_wait_for_a_load_of_this_thread_is_refused() {
    let mut slot = PluginSlot::<Served>::new(for_no_block(), notifiers());
    let never = || hosting::on_this_thread(|_| Poll::Pending);

    let call = slot.load(never()).expect("asked");
    let error = slot.wait(call).expect_err("the load is not there");
    assert_eq!(error.kind(), ErrorKind::WrongThread, "{error}");
    assert!(!slot.is_moving() && slot.is_empty());

    let mut call = slot.load(never()).expect("asked");
    let error = slot.wait_while_moving().expect_err("the load is not there");
    assert_eq!(error.kind(), ErrorKind::WrongThread, "{error}");
    assert!(slot.is_moving(), "the load goes on");
    assert!(matches!(
        slot.try_wait(&mut call),
        Err(TryWaitError::Pending)
    ));
}

/// A load bound to this thread that is there as the wait first looks needs no turn of its run loop:
/// it is waited for with success, also if it was not there as it was handed over.
pub(crate) fn a_load_of_this_thread_that_is_there_at_once_is_waited_for(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let mut slot = PluginSlot::<Served>::new(setup, notifiers());
    let mut loaded = Some(
        load_in_server(&server_path(), &files, format)
            .wait()
            .expect("loads"),
    );
    // The slot looks as it takes the reply, which finds nothing; the next look is the wait's.
    let mut looks = 0;
    let at_once = hosting::on_this_thread(move |_| {
        looks += 1;
        match loaded.take_if(|_| looks > 1) {
            Some(loaded) => Poll::Ready(Ok(loaded)),
            None => Poll::Pending,
        }
    });
    let call = slot.load(at_once).expect("asked");
    slot.wait(call).expect("it is there");
    assert!(
        matches!(slot.status(), Status::Playing),
        "{:?}",
        slot.status()
    );
}

/// An Audio Unit in this process loads on the main thread, and a wait there stops the run loop that
/// such a load may need. Whether one is there at once is the system's doing, as Apple's delay has
/// been when loaded with the default: so a wait succeeds or is refused, and ends either way.
#[cfg(target_os = "macos")]
pub(crate) fn a_wait_for_the_load_of_an_audio_unit_ends() {
    let (mut slot, host) =
        PluginSlot::<host::Plugin>::in_process(for_no_block(), notifiers(), test_host());
    let main = MainThreadMarker::new().expect("a trial runs on the main thread");
    let delay: PluginId = "au:aufx/dely/appl".parse().expect("an id");
    let call = slot
        .load(host::Plugin::load(delay.clone(), &host, main))
        .expect("asked");
    match slot.wait(call) {
        Ok(()) => assert!(!slot.is_empty()),
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::WrongThread, "{error}");
            assert!(!slot.is_moving() && slot.is_empty());
        }
    }

    let _call = slot
        .load(host::Plugin::load(delay, &host, main))
        .expect("asked");
    match slot.wait_while_moving() {
        Ok(()) => assert!(!slot.is_moving()),
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::WrongThread, "{error}");
            assert!(slot.is_moving(), "the load goes on");
        }
    }
}

/// A load over a plugin whose window is open says that the window closed, and one over a plugin
/// with none says nothing of it.
pub(crate) fn a_replacement_says_the_window_closed(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let screen = Screen::new(&server_path());
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    let load = || load_in_server(screen.server(), &files, format);
    let call = slot.load(load()).expect("asked");
    slot.wait(call).expect("loaded");
    let mut editor = slot
        .instance_mut()
        .and_then(|controller| controller.editor())
        .expect("an editor");
    editor
        .open_window("a window")
        .wait_timeout(LIMIT)
        .expect("opens");
    let closed = |said: &[SlotEvent]| {
        said.iter()
            .any(|event| matches!(event, SlotEvent::Notice(Notice::EditorClosed)))
    };
    let layout = setup.layout.clone();
    begin_a_gesture(&mut slot, &layout, format);
    let call = slot.load(load()).expect("asked");
    slot.wait(call).expect("loaded again");
    let said: Vec<_> = std::iter::from_fn(|| slot.try_next_event()).collect();
    let at = places(&said, |event| {
        matches!(event, SlotEvent::Notice(Notice::EditorClosed))
    });
    assert!(closed(&said) && the_end(&said) < at[0], "{said:?}");
    let call = slot.load(load()).expect("asked");
    slot.wait(call).expect("loaded once more");
    let said: Vec<_> = std::iter::from_fn(|| slot.try_next_event()).collect();
    assert!(!closed(&said), "{said:?}");
}

/// A load asked while the plugin is activated again follows that move.
pub(crate) fn a_load_follows_a_move(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    let load = || load_in_server(&server_path(), &files, format);
    let call = slot.load(load()).expect("asked");
    slot.wait(call).expect("loaded");
    let _ = said_for_a_while(&mut slot);
    let gate = Gate::shut(&files, format);
    let configuring = slot.configure(setup).expect("asked");
    gate.await_the_plugin(&mut slot);
    let loading = slot.load(load()).expect("asked beside a move");
    // Long enough for the plugin of the load to be there: it waits for the move all the same.
    assert!(!has_started(&said_for_a_while(&mut slot)));
    gate.open();
    // Looked for with a limit: a call that the load took the place of is never answered.
    for (mut call, what) in [(configuring, "configured"), (loading, "loaded again")] {
        let start = Instant::now();
        loop {
            match slot.try_wait(&mut call) {
                Ok(()) => break,
                Err(TryWaitError::Pending) => std::thread::sleep(Duration::from_millis(2)),
                Err(error) => panic!("{what}: {error:?}"),
            }
            assert!(start.elapsed() < Duration::from_secs(20), "never {what}");
        }
    }
    assert!(
        matches!(slot.status(), Status::Playing),
        "{:?}",
        slot.status()
    );
}

/// Exits the process if it is not dropped in time: for a trial whose failure is a wait that never
/// returns.
struct Alarm {
    _dropped: mpsc::Sender<()>,
}

impl Alarm {
    fn new(what: &'static str) -> Alarm {
        let (dropped, is_dropped) = mpsc::channel();
        std::thread::spawn(move || {
            if is_dropped.recv_timeout(LIMIT) == Err(mpsc::RecvTimeoutError::Timeout) {
                eprintln!("{what}: the wait never returned");
                std::process::exit(1);
            }
        });
        Alarm { _dropped: dropped }
    }
}

/// A load asked while a remove waits for the block in its way is waited for in this process,
/// where its reply is the main thread's: by its call, and with
/// [`wait_while_moving`](PluginSlot::wait_while_moving).
pub(crate) fn a_load_follows_a_remove(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    for is_waiting_for_the_call in [true, false] {
        let (mut slot, host) =
            PluginSlot::<host::Plugin>::in_process(setup.clone(), notifiers(), test_host());
        install(&mut slot, in_process(&files, format, &host));
        let mut processor = slot.processor();
        block(&mut processor, &setup.layout).expect("it plays");
        let playing = processor.try_begin().expect("a plugin");
        let mut removing = slot.remove().expect("asked");
        let main = MainThreadMarker::new().expect("a trial runs on the main thread");
        let mut loading = slot
            .load(host::Plugin::load(source(&files, format), &host, main))
            .expect("asked");
        assert!(slot.is_moving(), "the remove waits for the block");
        drop(playing);
        if is_waiting_for_the_call {
            slot.wait(loading).expect("loaded");
        } else {
            slot.wait_while_moving().expect("no refusal");
            slot.try_wait(&mut loading).expect("loaded");
        }
        slot.try_wait(&mut removing).expect("removed");
        assert!(
            matches!(slot.status(), Status::Playing),
            "{:?}",
            slot.status()
        );
    }
}

/// A load that waits for a configure, which ends with its plugin as the server does, is still
/// looked at.
pub(crate) fn a_load_follows_a_move_that_its_server_ends(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&server, &files, format));
    let mut processor: SlotProcessor<Served, f32> = slot.processor();
    block(&mut processor, &setup.layout).expect("it plays");
    let playing = processor.try_begin().expect("a plugin");
    let mut configuring = slot.configure(setup.clone()).expect("asked");
    let mut loading = slot
        .load(load_in_server(&server_path(), &files, format))
        .expect("asked");
    server.kill();
    let start = Instant::now();
    while slot
        .instance_mut()
        .is_some_and(|controller| controller.server_exit().is_none())
    {
        assert!(start.elapsed() < LIMIT, "the server never ended");
        std::thread::sleep(Duration::from_millis(2));
    }
    // For the report to be there, so that the move ends in the first look.
    std::thread::sleep(Duration::from_millis(500));
    drop(playing);
    // A wake that is left over from before would have the wait look twice.
    std::thread::park_timeout(Duration::ZERO);
    let alarm = Alarm::new("a_load_follows_a_move_that_its_server_ends");
    slot.wait_while_moving().expect("no refusal");
    drop(alarm);
    assert!(
        matches!(
            slot.try_wait(&mut configuring),
            Err(TryWaitError::Failed(_))
        ),
        "the configure"
    );
    slot.try_wait(&mut loading).expect("loaded");
    assert!(
        matches!(slot.status(), Status::Playing),
        "{:?}",
        slot.status()
    );
}

fn gain_edit(event: &SlotEvent, kind: EditKind) -> bool {
    matches!(
        event,
        SlotEvent::Notice(Notice::Edit { id: of, kind: told })
            if *of == id(spec::id::GAIN) && *told == kind
    )
}

/// Has the test plugin begin a gesture on its gain, and waits until the slot has said so.
fn begin_a_gesture<P: Instance>(slot: &mut PluginSlot<P>, layout: &Layout, format: Format) {
    let mut processor: SlotProcessor<P, f32> = slot.processor();
    block(&mut processor, layout).expect("it plays");
    // A CLAP plugin tells its edits from a block, and a VST 3 one as it loads a state.
    match format {
        Format::Clap => knob(slot, SCRIPT, f64::from(spec::trigger::EDIT_OPEN) / 255.0),
        _ => session::load_scripted(slot, 0, spec::trigger::EDIT_OPEN, 0.5),
    }
    let start = Instant::now();
    loop {
        block(&mut processor, layout).expect("it plays");
        while let Some(event) = slot.try_next_event() {
            if gain_edit(&event, EditKind::Begin) {
                return;
            }
        }
        assert!(start.elapsed() < LIMIT, "no gesture began");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Where each event that `is` picks is.
fn places(said: &[SlotEvent], is: impl Fn(&SlotEvent) -> bool) -> Vec<usize> {
    (0..said.len()).filter(|&at| is(&said[at])).collect()
}

/// The one end of the gesture among `said`.
fn the_end(said: &[SlotEvent]) -> usize {
    let ends = places(said, |event| gain_edit(event, EditKind::End));
    assert_eq!(ends.len(), 1, "{said:?}");
    ends[0]
}

/// A gesture that is open when its plugin is replaced or removed is ended, and one of a plugin
/// that is configured again is not.
pub(crate) fn a_going_plugin_ends_its_gestures<P: Instance>(
    mut slot: PluginSlot<P>,
    loading: impl Fn(PluginSource) -> Reply<P::Loaded>,
    files: &PluginFiles,
    format: Format,
) {
    let call = slot.load(loading(source(files, format))).expect("asked");
    slot.wait(call).expect("loaded");
    let layout = setup(files, format).layout;

    begin_a_gesture(&mut slot, &layout, format);
    let call = slot.configure(setup(files, format)).expect("asked");
    slot.wait(call).expect("configured");
    let said: Vec<_> = std::iter::from_fn(|| slot.try_next_event()).collect();
    assert!(
        places(&said, |event| gain_edit(event, EditKind::End)).is_empty(),
        "the same instance goes on: {said:?}"
    );

    // The gesture is open still.
    let call = slot.load(loading(source(files, format))).expect("asked");
    slot.wait(call).expect("replaced");
    let said: Vec<_> = std::iter::from_fn(|| slot.try_next_event()).collect();
    let started = places(&said, |event| matches!(event, SlotEvent::Started { .. }));
    assert!(the_end(&said) < started[0], "{said:?}");

    begin_a_gesture(&mut slot, &layout, format);
    let call = slot.remove().expect("asked");
    slot.wait(call).expect("removed");
    let said: Vec<_> = std::iter::from_fn(|| slot.try_next_event()).collect();
    the_end(&said);
}

/// A gesture that is open when its plugin's server ends is ended, before the slot says so.
pub(crate) fn an_ended_plugin_ends_its_gestures(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let server = server();
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&server, &files, format));
    begin_a_gesture(&mut slot, &setup.layout, format);
    server.kill();
    let said = said_until(&mut slot, |event| matches!(event, SlotEvent::Ended(_)));
    assert_eq!(the_end(&said) + 2, said.len(), "{said:?}");
}

/// What the slot says, up to the first event that `is_it` picks.
fn said_until<P: Instance>(
    slot: &mut PluginSlot<P>,
    is_it: impl Fn(&SlotEvent) -> bool,
) -> Vec<SlotEvent> {
    let start = Instant::now();
    let mut said = Vec::new();
    loop {
        while let Some(event) = slot.try_next_event() {
            let is_found = is_it(&event);
            said.push(event);
            if is_found {
                return said;
            }
        }
        assert!(start.elapsed() < LIMIT, "not said: {said:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// What `status` finds in what a plugin in this process has said wakes whoever polls, where the
/// plugin's `Host` wakes nobody.
pub(crate) fn status_wakes_for_what_it_finds(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let (mut slot, _host) =
        PluginSlot::<host::Plugin>::in_process(setup.clone(), notifiers(), test_host());
    install(&mut slot, in_process(&files, format, &test_host()));
    let mut processor = slot.processor();
    block(&mut processor, &setup.layout).expect("it plays");
    session::load_scripted(&mut slot, 0, spec::trigger::VALUES_AT_TRACK, 0.5);
    let woken = Arc::new(Woken::default());
    let waker = Waker::from(Arc::clone(&woken));
    let mut context = Context::from_waker(&waker);
    while slot.poll_next_event(&mut context).is_ready() {}
    let track = TrackInfo {
        name: Some("drums".to_owned()),
        ..TrackInfo::default()
    };
    slot.instance_mut()
        .expect("a plugin")
        .set_track(&track)
        .expect("told");
    woken.0.store(false, Ordering::Release);
    let _ = slot.status();
    let is_woken = woken.0.load(Ordering::Acquire);
    let said: Vec<_> = std::iter::from_fn(|| slot.try_next_event()).collect();
    assert!(!said.is_empty(), "the plugin said nothing");
    assert!(is_woken, "who polls is woken: {said:?}");
}
