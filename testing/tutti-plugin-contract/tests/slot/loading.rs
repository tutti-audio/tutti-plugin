//! A slot takes a load itself, and says whether its plugin plays, loads, or why it does not.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use tutti_plugin_client::Plugin;
use tutti_plugin_contract::Screen;
use tutti_plugin_slot::Status;
use tutti_plugin_slot::tutti_plugin_types::Reply;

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

    let call = slot.load(load()).expect("asked");
    assert!(slot.is_moving() && !slot.is_empty());
    let busy = slot.load(load()).expect_err("a load runs");
    assert_eq!(busy.kind(), ErrorKind::Busy);
    let busy = slot.remove().expect_err("a load runs");
    assert_eq!(busy.kind(), ErrorKind::Busy);
    drop(call);
    assert!(
        matches!(slot.status(), Status::Empty),
        "{:?}",
        slot.status()
    );
    assert!(!slot.is_moving() && slot.is_empty());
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

/// With the server's end known to the client and not yet reported: a call that is answered at the
/// end runs the host's notify function first, and that one is held.
pub(crate) fn an_ended_server_is_seen_before_its_report(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let server = server();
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
    let mut slot = PluginSlot::<Served>::new(setup.clone(), notifiers());
    install(&mut slot, in_server(&server, &files, format));
    let other_files = PluginFiles::new();
    let (other, _reports): (Plugin, Reports) = server
        .load(source(&other_files, format), &held)
        .wait()
        .expect("loads");
    let gate = Gate::shut(&other_files, format);
    let activating = other.activate::<f32>(setup);
    let start = Instant::now();
    while !gate.waiting.exists() {
        assert!(start.elapsed() < LIMIT, "the plugin never came to the gate");
        std::thread::sleep(Duration::from_millis(2));
    }
    is_held.store(true, Ordering::Release);
    server.kill();
    let start = Instant::now();
    while slot
        .instance_mut()
        .is_some_and(|controller| controller.server_exit().is_none())
    {
        assert!(start.elapsed() < LIMIT, "the server never ended");
        std::thread::sleep(Duration::from_millis(2));
    }
    match slot.status() {
        Status::Ended(error) => assert_eq!(error.kind(), ErrorKind::Gone, "{error}"),
        other => panic!("{other:?}"),
    }
    let said: Vec<_> = std::iter::from_fn(|| slot.try_next_event()).collect();
    assert!(
        said.iter()
            .any(|event| matches!(event, SlotEvent::Ended(_))),
        "{said:?}"
    );
    release.send(()).expect("held");
    drop(activating);
}

/// A load over a plugin whose window is open says that the window closed, and one over a plugin
/// with none says nothing of it.
pub(crate) fn a_replacement_says_the_window_closed(format: Format) {
    let files = PluginFiles::new();
    let setup = setup(&files, format);
    let screen = Screen::new(&server_path());
    let mut slot = PluginSlot::<Served>::new(setup, notifiers());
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
    let call = slot.load(load()).expect("asked");
    slot.wait(call).expect("loaded again");
    let said: Vec<_> = std::iter::from_fn(|| slot.try_next_event()).collect();
    assert!(closed(&said), "{said:?}");
    let call = slot.load(load()).expect("asked");
    slot.wait(call).expect("loaded once more");
    let said: Vec<_> = std::iter::from_fn(|| slot.try_next_event()).collect();
    assert!(!closed(&said), "{said:?}");
}
