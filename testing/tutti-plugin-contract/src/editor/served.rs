//! The editor of a plugin in a server, in a window the server makes: the cases of the in-process editor that a client's
//! `Editor` (`open`, `close`, `is_open`) can run, under their names, and the server's own, of its window. Each runs on
//! a
//! [`Screen`] of its own.
//!
//! The order of an open is `gui.h`'s: `create`, `set_scale`, `can_resize`, `get_size`, `set_parent`, `show`; VST 3's is
//! the SDK sample host's: `createView`, `setFrame`, `getSize`, `canResize`, the scale, `attached`. The window then
//! takes the size the attached editor has.

#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
mod embedded;
#[cfg(windows)]
mod windows;
#[cfg(all(unix, not(target_os = "macos")))]
mod x11;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use tutti_plugin_client as client;
use tutti_plugin_types::{EditKind, ErrorKind, MenuPosition, Notice, ParamId};
use tutti_shared_plugin::transcript::{Kind, Saved};

use super::gestures;
use super::{Calls, SCALED, START, SYSTEM, asked_for, ended, is_clap, serial};
use crate::Format;
use crate::cases::{
    CaseContext, close, controller_transcripts, deactivate, load, transcripts, trigger_controller,
    trigger_plugin, try_load,
};
use crate::edits::edit;
use crate::events::start;
use crate::hosting::{Controller, Plugin, Processor};
use crate::menus::{action, ask, ran, refused};
use crate::os::Raw;
use crate::process::{end, layout, setup};
use crate::spec::{self, id, trigger};

/// Only a hang runs this out.
const LIMIT: Duration = Duration::from_secs(60);

/// A case of the editor in a server, on a display of its own.
pub type EditorCase = fn(&CaseContext<'_>, &Screen);

/// Where a case's server shows its windows. On X11 it is an `Xvfb` of the case's own, which has to be on `PATH`; on
/// Windows and macOS the session's screen.
#[derive(Debug)]
pub struct Screen {
    server: PathBuf,
    #[cfg(all(unix, not(target_os = "macos")))]
    x: x11::Display,
}

impl Screen {
    /// A screen for the server at `server`, the contract's example.
    ///
    /// # Panics
    ///
    /// On X11 when no `Xvfb` can be started.
    #[must_use]
    pub fn new(server: &Path) -> Screen {
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let x = x11::Display::start();
            let server = x.link(server, &format!("display-{}", x.number()));
            Screen { server, x }
        }
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        Screen {
            server: server.to_owned(),
        }
    }

    /// Waits until the window `handle` has `size`. Only X11's windows can be looked at from another process here.
    fn sized(&self, handle: u64, size: (u32, u32)) {
        #[cfg(all(unix, not(target_os = "macos")))]
        self.x.sized(handle, size);
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        let _ = (handle, size);
    }

    /// Waits until the window `handle` is no window, as [`Screen::sized`].
    fn gone(&self, handle: u64) {
        #[cfg(all(unix, not(target_os = "macos")))]
        self.x.gone(handle);
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        let _ = handle;
    }

    /// The executable to spawn, whose windows are on this screen.
    #[must_use]
    pub fn server(&self) -> &Path {
        &self.server
    }
}

/// The app's calls of a server's editor, for [`gestures`](super::gestures).
const CALLS: gestures::EditorCalls = gestures::EditorCalls {
    open: |_, controller| open(active_editor(controller)),
    shut: |controller| shut(active_editor(controller)),
    open_inactive: |_, plugin| open(editor(plugin)),
    shut_inactive: |plugin| shut(editor(plugin)),
};

fn gesture_cases(format: Format) -> Vec<(&'static str, EditorCase)> {
    let [ends, unread, before] = gestures::NAMES;
    let mut list: Vec<(&'static str, EditorCase)> = vec![
        (ends, |context, _| {
            gestures::ends_with_the_editor(context, &CALLS);
        }),
        (unread, |context, _| {
            gestures::ends_one_not_read_yet(context, &CALLS);
        }),
        (before, |context, _| {
            gestures::leaves_one_begun_before_it(context, &CALLS);
        }),
    ];
    if let Some(name) = gestures::inactive_name(format) {
        list.push((name, |context, _| {
            gestures::ends_one_of_an_inactive_plugin(context, &CALLS);
        }));
    }
    if let Some(name) = gestures::destroyed_name(format) {
        list.push((name, |context, _| {
            gestures::ends_with_a_destroyed_editor(context, &CALLS);
        }));
        list.push((
            "an_editor_the_plugin_closes_ends_its_gestures",
            lost_with_a_gesture,
        ));
        list.push((
            "an_editor_the_app_has_closed_is_not_closed_again",
            closed_already,
        ));
    }
    list
}

/// The cases of the editor of `format` in a server.
#[must_use]
pub fn server_editor_cases(format: Format) -> Vec<(&'static str, EditorCase)> {
    // An Audio Unit's editor is a view it makes later, with none of the calls the other formats are checked for.
    if format == Format::Au {
        return au_cases();
    }
    let mut list: Vec<(&'static str, EditorCase)> = vec![
        ("an_editor_is_called_in_the_headers_order", order_inactive),
        ("an_active_plugins_editor_is_called_in_order", order_active),
        ("opening_an_open_editor_is_invalid", open_twice),
        ("without_an_open_editor_nothing_is_called", not_open),
        ("a_refused_window_leaves_nothing", refused_window),
        ("a_scale_a_plugin_refuses_is_no_error", refused_scale),
        (
            "closing_the_plugin_ends_the_editor_first",
            closed_with_plugin,
        ),
        ("an_editor_stays_open_across_activation", across_activation),
        ("a_resize_the_plugin_asks_is_answered", resize_asked),
        ("a_resize_from_another_thread_is_applied", resize_elsewhere),
        ("a_plugin_that_asks_for_its_editor_is_heard", requested),
        ("a_size_that_overflows_is_malformed", overflow),
        ("no_editor_from_a_plugin_without_one", none),
        ("closing_the_editor_ends_the_plugins_menu", menu_closed),
        (
            "a_window_of_the_servers_is_not_the_apps_to_lay_out",
            own_window_layout,
        ),
        (
            "a_window_of_a_system_without_embedding_is_unsupported",
            no_embedding,
        ),
    ];
    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    list.extend(embedded::cases(format));
    #[cfg(windows)]
    list.extend(windows::cases(format));
    // A plugin has no run loop to have a timer on where VST 3's has none.
    if crate::run_loop::has_run_loop(format) {
        list.push(("a_timer_is_served_with_the_editor_open", timer));
    }
    match format {
        Format::Clap => list.extend([
            ("a_hide_is_answered_no", hide as EditorCase),
            (
                "a_menu_item_that_closes_the_editor_ends_the_menu",
                menu_closes,
            ),
            ("a_destroyed_editor_is_ended", destroyed),
            ("a_lost_editor_is_closed", lost),
            (
                "an_editor_that_says_it_is_not_shown_stays_open",
                refused_show,
            ),
        ]),
        Format::Vst3 => list.push(("a_negative_rect_is_malformed", negative)),
        Format::Au => unreachable!("an Audio Unit has cases of its own"),
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    list.extend(x11::cases(format));
    #[cfg(any(windows, target_os = "macos"))]
    list.push((
        "a_close_inside_the_plugins_own_loop_waits_for_it",
        closed_in_a_loop,
    ));
    list.extend(gesture_cases(format));
    list
}

/// The cases of an Audio Unit's editor: those of the other formats that its interface can express, and its own, for a
/// view that is made later.
fn au_cases() -> Vec<(&'static str, EditorCase)> {
    let mut list: Vec<(&'static str, EditorCase)> = vec![
        ("opening_an_open_editor_is_invalid", open_twice),
        ("without_an_open_editor_nothing_is_called", not_open),
        (
            "closing_the_plugin_ends_the_editor_first",
            closed_with_plugin,
        ),
        ("an_editor_stays_open_across_activation", across_activation),
        ("an_editor_is_made_put_in_and_ended", view_in_order),
        ("an_editor_closed_on_its_way_is_gone", closed_on_its_way),
        ("a_plugin_that_asks_for_a_size_gets_it", view_resize),
        ("a_size_that_overflows_is_malformed", overflow),
        ("no_editor_from_a_plugin_without_one", none),
        (
            "a_window_of_the_servers_is_not_the_apps_to_lay_out",
            own_window_layout,
        ),
        (
            "a_window_of_a_system_without_embedding_is_unsupported",
            no_embedding,
        ),
    ];
    list.extend(gesture_cases(Format::Au));
    list
}

/// The view is made, put in the server's window at the plugin's size, and ended by the close, as often as it is opened.
fn view_in_order(context: &CaseContext<'_>, _: &Screen) {
    let mut plugin = load(context);
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    for _ in 0..2 {
        open(editor(&mut plugin));
        let made = unparented(calls.of(&mut plugin));
        assert_eq!(
            made.first(),
            Some(&(Kind::EditorCreate, SYSTEM, 0.0)),
            "{made:?}"
        );
        assert!(
            made.contains(&(Kind::EditorParent, SYSTEM, 0.0)),
            "{made:?}"
        );
        assert_eq!(shown_size(&mut plugin), START);
        shut(editor(&mut plugin));
        let ends = calls.of(&mut plugin);
        assert_eq!(
            ends.last(),
            Some(&(Kind::EditorDestroy, 0, 0.0)),
            "{ends:?}"
        );
    }
    close(plugin);
}

fn shown_size(plugin: &mut Plugin) -> (u32, u32) {
    let size = editor(plugin).size().wait_timeout(LIMIT).expect("a size");
    (size.width, size.height)
}

/// Closed before the unit has handed its view over, the open answers `Gone`, and the editor can be opened again. The
/// view may also have come first: then the open has succeeded.
fn closed_on_its_way(context: &CaseContext<'_>, _: &Screen) {
    let mut plugin = load(context);
    let opened = editor(&mut plugin).open_window("contract");
    let closed = editor(&mut plugin).close();
    if let Err(error) = answer(opened) {
        assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    }
    answer(closed).expect("a close");
    assert!(!editor(&mut plugin).is_open());
    open(editor(&mut plugin));
    close(plugin);
}

/// A unit's new preferred size: the server's window follows it, and the app is told nothing.
fn view_resize(context: &CaseContext<'_>, _: &Screen) {
    let mut plugin = load(context);
    open(editor(&mut plugin));
    plugin.take_notices();
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_RESIZE);
    assert_eq!(plugin.take_notices(), []);
    assert_eq!(shown_size(&mut plugin), super::ASKED);
    let (width, height) = super::ASKED;
    let given = calls.of(&mut plugin);
    assert!(
        given.contains(&(Kind::EditorSetSize, width, f64::from(height))),
        "{given:?}"
    );
    close(plugin);
}

fn editor(plugin: &mut Plugin) -> client::Editor<'_> {
    match plugin {
        Plugin::Remote(plugin, _) => plugin.editor().expect("a server's plugin"),
        Plugin::Local(_) => panic!("a case of the server's"),
    }
}

fn active_editor(controller: &mut Controller) -> client::Editor<'_> {
    match controller {
        Controller::Remote(controller, _) => controller.editor().expect("a server's plugin"),
        Controller::Local(..) => panic!("a case of the server's"),
    }
}

fn answer(mut reply: client::Reply<()>) -> Result<(), tutti_plugin_types::Error> {
    reply.wait_timeout(LIMIT).map_err(Into::into)
}

fn open(mut editor: client::Editor<'_>) {
    answer(editor.open_window("contract")).unwrap_or_else(|e| panic!("open: {e}"));
    assert!(editor.is_open());
}

fn shut(mut editor: client::Editor<'_>) {
    answer(editor.close()).unwrap_or_else(|e| panic!("close: {e}"));
    assert!(!editor.is_open());
}

fn activate(context: &CaseContext<'_>, plugin: Plugin) -> (Controller, Processor<f32>) {
    plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"))
}

/// The editor closes, and then the plugin, each with a menu of its own open in the app.
fn menu_closed(context: &CaseContext<'_>, _: &Screen) {
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let request = ask(&mut plugin, trigger::MENU);
    let (x, y) = spec::menu::AT;
    assert_eq!(request.position, MenuPosition::Window { x, y });
    shut(editor(&mut plugin));
    refused(
        &mut plugin,
        action(&request.items, "First"),
        ErrorKind::NotFound,
    );
    assert_eq!(ran(&mut plugin), []);
    open(editor(&mut plugin));
    ask(&mut plugin, trigger::MENU);
    close(plugin);
}

/// The server closes the editor as soon as the plugin says so from inside an item.
fn menu_closes(context: &CaseContext<'_>, _: &Screen) {
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let request = ask(&mut plugin, trigger::MENU);
    let listed = plugin.menu_items(None).expect("listed");
    plugin.run_menu_item(action(&listed, "Close")).expect("run");
    let notices = plugin.take_notices();
    assert!(notices.contains(&Notice::EditorClosed), "{notices:?}");
    assert!(!editor(&mut plugin).is_open());
    refused(
        &mut plugin,
        action(&request.items, "First"),
        ErrorKind::NotFound,
    );
    close(plugin);
}

/// A server's plugin, with what its host's wake says.
struct PluginWithWake {
    plugin: Plugin,
    wake: Receiver<()>,
}

fn plugin_with_wake(context: &CaseContext<'_>) -> PluginWithWake {
    let (wake, woken) = mpsc::channel();
    let wake = Arc::new(move || {
        let _ = wake.send(());
    });
    let id = spec::plugin_id(context.format);
    let plugin = try_load(
        context,
        context.plugin_files.file(context.format),
        &id,
        Some(wake),
    )
    .unwrap_or_else(|e| panic!("the test plugin does not load: {e}"));
    PluginWithWake {
        plugin,
        wake: woken,
    }
}

impl PluginWithWake {
    /// Waits until `notice` has arrived, with no call to the server.
    fn hear(&mut self, notice: &Notice) {
        while !self.plugin.arrived_notices().contains(notice) {
            self.wake
                .recv_timeout(LIMIT)
                .unwrap_or_else(|e| panic!("the server never told {notice:?}: {e}"));
        }
    }
}

/// The calls of an open: the parent, a window of the server's, is left out of the figure.
fn opened(format: Format) -> Vec<(Kind, u32, f64)> {
    opened_at(format, SCALED.then_some(1.0))
}

/// [`opened`] at the scale told, when one is.
fn opened_at(format: Format, scale: Option<f64>) -> Vec<(Kind, u32, f64)> {
    let scaled: Vec<(Kind, u32, f64)> = scale
        .map(|scale| (Kind::EditorScale, 0, scale))
        .into_iter()
        .collect();
    let sized = [(Kind::EditorCanResize, 0, 0.0), (Kind::EditorSize, 0, 0.0)];
    let parent = (Kind::EditorParent, SYSTEM, 0.0);
    let mut calls = Vec::new();
    if is_clap(format) {
        calls.push((Kind::EditorCreate, SYSTEM, 0.0));
        calls.extend(scaled.clone());
        calls.extend(sized);
        calls.push(parent);
        calls.push((Kind::EditorShow, 0, 0.0));
    } else {
        calls.extend([sized[1], sized[0]]);
        calls.extend(scaled);
        calls.push(parent);
    }
    // Attached: whether it resizes and how large it is, for the window.
    calls.extend(sized);
    calls
}

/// The calls with the parent's handle, which the server chose, taken out.
fn unparented(mut calls: Vec<(Kind, u32, f64)>) -> Vec<(Kind, u32, f64)> {
    for call in &mut calls {
        if call.0 == Kind::EditorParent {
            assert!(call.2 != 0.0, "the parent is a window");
            call.2 = 0.0;
        }
    }
    calls
}

/// The handle of the window the editor was last put in.
fn parent(all: Vec<Saved>) -> u64 {
    let calls = super::editor_records(all);
    let found = calls.iter().rev().find(|call| call.0 == Kind::EditorParent);
    found.expect("a parent").2 as u64
}

/// Whether any editor of the library, in this server, holds the window `handle`.
fn in_use(context: &CaseContext<'_>, handle: u64) -> bool {
    let mut probe = load(context);
    let in_use = transcripts(&mut probe)
        .last()
        .expect("a transcript")
        .parents
        .contains(&handle);
    close(probe);
    in_use
}

/// Reads the editor calls a `P` recorded since the last read.
type Records<P> = fn(&mut Calls, &mut P) -> Vec<(Kind, u32, f64)>;

/// Open, close and open again, each with the calls of the headers.
fn use_in_order<P>(
    context: &CaseContext<'_>,
    plugin: &mut P,
    of: fn(&mut P) -> client::Editor<'_>,
    records: Records<P>,
) {
    let mut calls = Calls::new();
    records(&mut calls, plugin);
    let mut made = asked_for(context.format);
    made.extend(opened(context.format));
    open(of(plugin));
    assert_eq!(unparented(records(&mut calls, plugin)), made);

    shut(of(plugin));
    assert_eq!(records(&mut calls, plugin), ended(context.format));
    shut(of(plugin));
    assert_eq!(records(&mut calls, plugin), []);

    let mut again = asked_for(context.format);
    again.extend(opened(context.format));
    open(of(plugin));
    assert_eq!(unparented(records(&mut calls, plugin)), again);
}

fn order_inactive(context: &CaseContext<'_>, _: &Screen) {
    let mut plugin = load(context);
    use_in_order(context, &mut plugin, editor, Calls::of);
    close(plugin);
}

fn order_active(context: &CaseContext<'_>, _: &Screen) {
    let (mut controller, processor) = activate(context, load(context));
    use_in_order(context, &mut controller, active_editor, Calls::active);
    end(controller, processor);
}

fn open_twice(context: &CaseContext<'_>, screen: &Screen) {
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    let error = answer(editor(&mut plugin).open_window("contract")).expect_err("open already");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert_eq!(calls.of(&mut plugin), []);
    assert!(editor(&mut plugin).is_open());
    // The window is the one the editor was opened in, still the server's to take down.
    let handle = parent(transcripts(&mut plugin));
    screen.sized(handle, START);
    shut(editor(&mut plugin));
    screen.gone(handle);
    close(plugin);
}

fn not_open(context: &CaseContext<'_>, _: &Screen) {
    let mut plugin = load(context);
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    assert!(!editor(&mut plugin).is_open());
    shut(editor(&mut plugin));
    assert_eq!(calls.of(&mut plugin), []);
    close(plugin);
}

fn refused_window(context: &CaseContext<'_>, screen: &Screen) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_REFUSE_PARENT);
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    let error = answer(editor(&mut plugin).open_window("contract")).expect_err("refused");
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert!(error.reason().starts_with("open: "), "{error}");
    let made = calls.of(&mut plugin);
    assert_eq!(
        made.last(),
        Some(&(Kind::EditorDestroy, 0, 0.0)),
        "{made:?}"
    );
    assert!(!editor(&mut plugin).is_open());
    screen.gone(parent(transcripts(&mut plugin)));

    trigger_plugin(&mut plugin, 0, 0);
    open(editor(&mut plugin));
    close(plugin);
}

fn refused_scale(context: &CaseContext<'_>, _: &Screen) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_REFUSE_SCALE);
    open(editor(&mut plugin));
    close(plugin);
}

fn closed_with_plugin(context: &CaseContext<'_>, screen: &Screen) {
    let open = |plugin: &mut Plugin| open(editor(plugin));
    ends_with_plugin(context, &open, &|window| screen.gone(window));
}

/// Closing or dropping a plugin with an open editor, inactive or active, ends the editor before the plugin, and its
/// window goes. `open` opens the editor, and `gone` waits until its window has gone.
fn ends_with_plugin(context: &CaseContext<'_>, open: &dyn Fn(&mut Plugin), gone: &dyn Fn(u64)) {
    type End = fn(&CaseContext<'_>, Plugin);
    let ends: [(&str, End); 4] = [
        ("Plugin::close", |_, plugin| close(plugin)),
        ("drop of a plugin", |_, plugin| drop(plugin)),
        ("Controller::close", |context, plugin| {
            let (controller, processor) = activate(context, plugin);
            end(controller, processor);
        }),
        ("drop of a controller", |context, plugin| {
            let (controller, processor) = activate(context, plugin);
            drop(processor);
            drop(controller);
        }),
    ];
    for (name, finish) in ends {
        let mut plugin = load(context);
        open(&mut plugin);
        let saved = transcripts(&mut plugin);
        let serial = serial(saved.clone());
        let handle = parent(saved);
        assert!(
            in_use(context, handle),
            "{name}: the editor holds its window"
        );
        // Loaded before the end, so that the library, and what it remembers of the ended object, stays.
        let mut probe = load(context);
        finish(context, plugin);
        // A drop is told to the server and not waited for; the probe's save is answered after it.
        let kinds = loop_until(name, || {
            transcripts(&mut probe)
                .last()
                .and_then(|t| t.farewell(serial).map(<[Kind]>::to_vec))
        });
        let at = |kind| kinds.iter().position(|&k| k == kind);
        assert!(
            at(Kind::EditorDestroy) < at(Kind::Terminate) && at(Kind::EditorDestroy).is_some(),
            "{name}: {kinds:?}"
        );
        assert!(!in_use(context, handle), "{name}");
        gone(handle);
        close(probe);
    }
}

/// What `find` finds, once it does.
pub(crate) fn loop_until<T>(what: &str, mut find: impl FnMut() -> Option<T>) -> T {
    let limit = std::time::Instant::now() + LIMIT;
    loop {
        if let Some(found) = find() {
            return found;
        }
        assert!(std::time::Instant::now() < limit, "{what}: never");
        std::thread::yield_now();
    }
}

fn across_activation(context: &CaseContext<'_>, _: &Screen) {
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    let (mut controller, processor) = activate(context, plugin);
    assert_eq!(calls.active(&mut controller), []);
    assert!(active_editor(&mut controller).is_open());
    let mut plugin = deactivate(controller, processor);
    assert!(editor(&mut plugin).is_open());
    assert_eq!(calls.of(&mut plugin), []);
    shut(editor(&mut plugin));
    close(plugin);
}

fn answers(all: Vec<Saved>) -> Vec<(u32, bool)> {
    super::editor_records(all)
        .into_iter()
        .filter(|call| call.0 == Kind::EditorAnswer)
        .map(|(_, id, value)| (id, value == 1.0))
        .collect()
}

/// The server's window takes the size and the plugin is told yes. VST 3 then gives the view the size (`onSize`).
fn resize_asked(context: &CaseContext<'_>, screen: &Screen) {
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    screen.sized(parent(transcripts(&mut plugin)), START);
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_RESIZE);
    assert_eq!(answers(transcripts(&mut plugin)), [(0, true)]);
    screen.sized(parent(transcripts(&mut plugin)), super::ASKED);
    let made = calls.of(&mut plugin);
    let resized = (
        Kind::EditorSetSize,
        super::ASKED.0,
        f64::from(super::ASKED.1),
    );
    assert_eq!(
        made.contains(&resized),
        !is_clap(context.format),
        "{made:?}"
    );
    close(plugin);
}

/// Asked off the main thread, the server resizes its window and gives the editor the size; the app is told nothing.
fn resize_elsewhere(context: &CaseContext<'_>, screen: &Screen) {
    let mut plugin = load(context);
    open(editor(&mut plugin));
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_RESIZE_THREAD);
    assert_eq!(plugin.take_notices(), []);
    let resized = (
        Kind::EditorSetSize,
        super::ASKED.0,
        f64::from(super::ASKED.1),
    );
    let made = super::editor_records(transcripts(&mut plugin));
    assert!(made.contains(&resized), "{made:?}");
    screen.sized(parent(transcripts(&mut plugin)), super::ASKED);
    close(plugin);
}

fn requested(context: &CaseContext<'_>, _: &Screen) {
    let ways: &[u8] = match context.format {
        Format::Clap => &[trigger::OPEN_EDITOR, trigger::EDITOR_SHOW_THREAD],
        Format::Vst3 => &[trigger::OPEN_EDITOR],
        Format::Au => unreachable!("an Audio Unit does not ask for its editor"),
    };
    for &way in ways {
        let (mut controller, processor) = activate(context, load(context));
        trigger_controller(&mut controller, 0, way, None);
        assert_eq!(
            controller.take_notices(),
            [Notice::EditorRequested],
            "trigger {way}"
        );
        assert!(!active_editor(&mut controller).is_open());
        end(controller, processor);
    }
}

/// A plugin whose size is none fails the open, which leaves nothing.
fn unsized_open(context: &CaseContext<'_>, told: u8) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, told);
    let error = answer(editor(&mut plugin).open_window("contract")).expect_err("no size");
    assert_eq!(error.kind(), ErrorKind::Malformed, "{error}");
    assert!(!editor(&mut plugin).is_open());
    // An Audio Unit keeps the size it asked for until it asks for another.
    let mended = if context.format == Format::Au {
        trigger::EDITOR_RESIZE
    } else {
        0
    };
    trigger_plugin(&mut plugin, 0, mended);
    open(editor(&mut plugin));
    close(plugin);
}

fn overflow(context: &CaseContext<'_>, _: &Screen) {
    unsized_open(context, trigger::EDITOR_OVERFLOW);
}

fn negative(context: &CaseContext<'_>, _: &Screen) {
    unsized_open(context, trigger::EDITOR_NEGATIVE);
}

fn none(context: &CaseContext<'_>, _: &Screen) {
    // Apple's interface names no window system.
    let other = (context.format != Format::Au).then_some(trigger::EDITOR_OTHER_SYSTEM);
    for missing in [trigger::NO_EDITOR].into_iter().chain(other) {
        let mut plugin = load(context);
        trigger_plugin(&mut plugin, 0, missing);
        let error = answer(editor(&mut plugin).open_window("contract")).expect_err("no editor");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
        assert!(!editor(&mut plugin).is_open());
        close(plugin);
    }
}

/// Three calls of a plugin's timer with its editor open and the client silent, inactive and then active.
fn timer(context: &CaseContext<'_>, _: &Screen) {
    let timers = |saved: Vec<Saved>| {
        let records = &saved.last().expect("a transcript").records;
        records
            .iter()
            .filter(|r| r.kind == Kind::TimerCalled)
            .count()
    };
    let mut loaded = plugin_with_wake(context);
    open(editor(&mut loaded.plugin));
    trigger_plugin(&mut loaded.plugin, 0, trigger::TIMER_DIRTY);
    loaded.hear(&Notice::StateDirty);
    assert_eq!(timers(transcripts(&mut loaded.plugin)), 3);
    let (mut controller, processor) = activate(context, loaded.plugin);
    trigger_controller(&mut controller, 0, trigger::TIMER_DIRTY, None);
    while !controller.arrived_notices().contains(&Notice::StateDirty) {
        loaded
            .wake
            .recv_timeout(LIMIT)
            .expect("the server does not serve the plugin's timer");
    }
    assert!(active_editor(&mut controller).is_open());
    assert_eq!(timers(controller_transcripts(&mut controller)), 6);
    end(controller, processor);
}

/// The client closes the plugin while a loop of the plugin's own runs on the server's main thread, under the plugin's
/// code: the server ends it once the loop has returned. The test plugin ends the process when ended inside its loop.
#[cfg(any(windows, target_os = "macos"))]
fn closed_in_a_loop(context: &CaseContext<'_>, _: &Screen) {
    let mut loaded = plugin_with_wake(context);
    open(editor(&mut loaded.plugin));
    trigger_plugin(&mut loaded.plugin, 0, trigger::EDITOR_MODAL);
    // Told from inside the loop.
    loaded.hear(&Notice::StateDirty);
    close(loaded.plugin);
    close(load(context));
}

/// `set_size`, `set_scale` and `adjust_size` are of an app's own window: for one of the server's they fail by name and
/// the plugin is not called. `size` and `can_resize` answer for both.
fn own_window_layout(context: &CaseContext<'_>, _: &Screen) {
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    let asked = tutti_plugin_types::EditorSize::new(430, 310);
    let refused = [
        ("set_size: ", answer(editor(&mut plugin).set_size(asked))),
        ("set_scale: ", answer(editor(&mut plugin).set_scale(2.0))),
        (
            "adjust_size: ",
            editor(&mut plugin)
                .adjust_size(asked)
                .wait_timeout(LIMIT)
                .map(drop)
                .map_err(Into::into),
        ),
    ];
    for (call, result) in refused {
        let error = result.expect_err(call);
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        assert!(error.reason().starts_with(call), "{error}");
    }
    assert_eq!(calls.of(&mut plugin), []);
    let size = editor(&mut plugin)
        .size()
        .wait_timeout(LIMIT)
        .expect("a size");
    assert_eq!((size.width, size.height), START);
    let can = editor(&mut plugin).can_resize().wait_timeout(LIMIT);
    assert!(can.expect("answered"));
    close(plugin);
}

/// A window of AppKit's or Wayland's is refused before the server is asked, with the way that works named. So is any
/// window on macOS, whose server has no embedding.
fn no_embedding(context: &CaseContext<'_>, _: &Screen) {
    use client::raw_window_handle::{
        AppKitWindowHandle, RawWindowHandle, WaylandWindowHandle, XlibWindowHandle,
    };
    let dangling = std::ptr::NonNull::<std::ffi::c_void>::dangling();
    let mut handles = vec![
        RawWindowHandle::AppKit(AppKitWindowHandle::new(dangling)),
        RawWindowHandle::Wayland(WaylandWindowHandle::new(dangling)),
    ];
    if cfg!(target_os = "macos") {
        handles.push(RawWindowHandle::Xlib(XlibWindowHandle::new(1)));
    }
    let mut plugin = load(context);
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    for handle in handles {
        let error = editor(&mut plugin)
            .open_in(&Raw(handle), 1.0)
            .wait_timeout(LIMIT)
            .map(drop)
            .map_err(tutti_plugin_types::Error::from)
            .expect_err("no embedding");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
        assert!(error.reason().contains("`open_window`"), "{error}");
        assert!(!editor(&mut plugin).is_open());
    }
    let made = calls.of(&mut plugin);
    assert!(
        made.iter().all(|call| call.0 != Kind::EditorParent),
        "{made:?}"
    );
    close(plugin);
}

fn hide(context: &CaseContext<'_>, _: &Screen) {
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let (mut controller, processor) = activate(context, plugin);
    trigger_controller(&mut controller, 0, trigger::EDITOR_HIDE, None);
    assert_eq!(
        answers(controller_transcripts(&mut controller)),
        [(2, false)]
    );
    assert_eq!(controller.take_notices(), []);
    assert!(active_editor(&mut controller).is_open());
    end(controller, processor);
}

/// `gui.closed`: the server closes, as `gui.h` asks (`destroy` after `closed(true)`), and tells the app.
fn closed_by_plugin(context: &CaseContext<'_>, told: u8) {
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let (mut controller, processor) = activate(context, plugin);
    let mut calls = Calls::new();
    calls.active(&mut controller);
    trigger_controller(&mut controller, 0, told, None);
    assert_eq!(controller.take_notices(), [Notice::EditorClosed]);
    assert!(!active_editor(&mut controller).is_open());
    assert_eq!(calls.active(&mut controller), ended(context.format));
    open(active_editor(&mut controller));
    end(controller, processor);
}

fn destroyed(context: &CaseContext<'_>, _: &Screen) {
    closed_by_plugin(context, trigger::EDITOR_CLOSED);
}

fn lost(context: &CaseContext<'_>, _: &Screen) {
    closed_by_plugin(context, trigger::EDITOR_LOST);
}

/// The server closes an editor the plugin says is closed, and tells the ends of its gestures
/// then: nothing is asked of it afterwards, and no block runs.
fn lost_with_a_gesture(context: &CaseContext<'_>, _: &Screen) {
    let (mut controller, mut processor) = start(context, 0);
    open(active_editor(&mut controller));
    edit(context, &mut controller, &mut processor, trigger::EDIT_OPEN);
    let mut told = controller.take_notices();
    trigger_controller(&mut controller, 0, trigger::EDITOR_LOST, None);
    told.clear();
    let began = Instant::now();
    while !told.contains(&Notice::EditorClosed) {
        assert!(
            began.elapsed() < LIMIT,
            "the server never closed it: {told:?}"
        );
        thread::sleep(Duration::from_millis(5));
        told.extend(controller.arrived_notices());
    }
    let end = Notice::Edit {
        id: ParamId::new(id::GAIN),
        kind: EditKind::End,
    };
    assert!(told.contains(&end), "{told:?}");
    assert!(!processor.in_gesture(ParamId::new(id::GAIN)));
    crate::process::end(controller, processor);
}

/// A plugin that says its window is closed after the app has closed it: the app is not told of an
/// end it made.
fn closed_already(context: &CaseContext<'_>, _: &Screen) {
    let (mut controller, processor) = start(context, 0);
    open(active_editor(&mut controller));
    active_editor(&mut controller)
        .close()
        .wait_timeout(LIMIT)
        .expect("closes");
    let _ = controller.take_notices();
    trigger_controller(&mut controller, 0, trigger::EDITOR_CLOSED, None);
    let began = Instant::now();
    let mut told = Vec::new();
    while began.elapsed() < Duration::from_millis(300) {
        thread::sleep(Duration::from_millis(5));
        told.extend(controller.arrived_notices());
    }
    assert!(!told.contains(&Notice::EditorClosed), "{told:?}");
    crate::process::end(controller, processor);
}

fn refused_show(context: &CaseContext<'_>, _: &Screen) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_REFUSE_SHOW);
    open(editor(&mut plugin));
    assert!(editor(&mut plugin).is_open());
    close(plugin);
}
