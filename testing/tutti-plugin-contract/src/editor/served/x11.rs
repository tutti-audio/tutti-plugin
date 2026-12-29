//! The X11 side of the editor cases: a display of a case's own, and what a window manager, a user and a plugin's own
//! connection do to the server's window.
//!
//! The display has no window manager, so the server's window is the one child of the root that has a name, and a
//! configure or a focus from here reaches it as asked. A case that needs one has this connection be it.

use std::cell::RefCell;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use tutti_plugin_client::raw_window_handle::{RawWindowHandle, XlibWindowHandle};
use tutti_plugin_types::{ErrorKind, Notice};
use tutti_shared_plugin::transcript::Kind;
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, CONFIGURE_NOTIFY_EVENT, ChangeWindowAttributesAux, ClientMessageEvent, ConfigWindow,
    ConfigureNotifyEvent, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask,
    InputFocus, KEY_PRESS_EVENT, KeyButMask, KeyPressEvent, MapState, PropMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::{
    EditorCase, LIMIT, Screen, activate, active_editor, answer, editor, open, parent,
    plugin_with_wake, shut,
};
use crate::Format;
use crate::cases::{CaseContext, close, load, transcripts, trigger_plugin};
use crate::editor::{Calls, ended, is_clap};
use crate::os::Raw;
use crate::process::{end, run_a_block};
use crate::spec::trigger;

pub(super) fn cases(format: Format) -> Vec<(&'static str, EditorCase)> {
    let mut list: Vec<(&'static str, EditorCase)> = vec![
        ("a_window_its_user_closes_ends_the_editor", user_closes),
        ("a_size_a_user_drags_to_is_the_plugins", user_resizes),
        ("a_size_a_window_manager_keeps_is_answered_once", kept_size),
        ("a_window_inside_is_embedded_and_given_keys", embedded),
        ("the_displays_scale_is_given_and_its_change", scale),
        (
            "a_window_follows_an_editor_that_grows_with_the_scale",
            scale_grows,
        ),
        ("without_a_display_an_open_fails_and_audio_runs", no_display),
        ("a_plugin_that_asks_with_its_editor_open_is_raised", raised),
        ("a_server_that_ends_closes_the_editor", server_ends),
        ("a_display_that_goes_closes_the_editor", display_goes),
        (
            "a_window_inside_takes_the_keys_under_the_pointer",
            pointer_focus,
        ),
        ("a_plugins_window_inside_is_told_its_place", place),
        ("an_x11_error_of_a_plugins_does_not_end_the_server", x_error),
    ];
    if format == Format::Vst3 {
        list.push(("the_view_is_told_of_focus_and_keys", focus_and_keys));
    }
    list
}

/// Xlib ends a process at an error, unless its host has set a handler.
fn x_error(context: &CaseContext<'_>, _: &Screen) {
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_X_ERROR);
    open(editor(&mut plugin));
    assert!(editor(&mut plugin).is_open());
    close(plugin);
}

impl Screen {
    pub(super) fn set_dpi(&self, dpi: u32) {
        self.x.set_dpi(dpi);
    }
}

/// A window of the app's, on the case's own connection.
pub(super) struct AppWindow<'a> {
    x: &'a Display,
    window: u32,
}

impl<'a> AppWindow<'a> {
    /// A mapped window at (50, 60) of the root.
    pub(super) fn new(screen: &'a Screen) -> AppWindow<'a> {
        let x = &screen.x;
        let window = x.connection.generate_id().expect("an id");
        x.connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                x.root,
                50,
                60,
                800,
                600,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new(),
            )
            .expect("a window")
            .check()
            .expect("a window");
        x.connection
            .map_window(window)
            .expect("mapped")
            .check()
            .expect("mapped");
        AppWindow { x, window }
    }

    pub(super) fn id(&self) -> u64 {
        self.window.into()
    }

    pub(super) fn handle(&self) -> Raw {
        Raw(RawWindowHandle::Xlib(XlibWindowHandle::new(
            self.window.into(),
        )))
    }

    /// Destroys the window, as an app that goes wrong.
    pub(super) fn destroy(&self) {
        self.x
            .connection
            .destroy_window(self.window)
            .expect("destroyed")
            .check()
            .expect("destroyed");
    }

    pub(super) fn exists(&self) -> bool {
        self.x.geometry(self.window).is_some()
    }

    pub(super) fn children(&self) -> Vec<u64> {
        let tree = self.x.connection.query_tree(self.window).expect("a tree");
        let children = tree.reply().expect("the windows inside").children;
        children.into_iter().map(u64::from).collect()
    }

    pub(super) fn sized(&self, window: u64, size: (u32, u32)) {
        self.x.sized(window, size);
    }

    pub(super) fn gone(&self, window: u64) {
        self.x.gone(window);
    }
}

/// An `Xvfb` and this case's connection to it. The server ends when its last client leaves, so also when the test
/// process dies.
#[derive(Debug)]
pub(super) struct Display {
    xvfb: RefCell<Child>,
    number: u32,
    connection: RustConnection,
    root: u32,
    links: tempfile::TempDir,
}

impl Display {
    pub(super) fn start() -> Display {
        let mut xvfb = Command::new("Xvfb")
            .args(["-displayfd", "1", "-screen", "0", "1920x1080x24"])
            .args(["-nolisten", "tcp", "-nolisten", "unix", "-nolock"])
            .arg("-terminate")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("the editor cases need `Xvfb` on PATH: {e}"));
        let mut said = String::new();
        BufReader::new(xvfb.stdout.take().expect("Xvfb's output"))
            .read_line(&mut said)
            .expect("Xvfb's display number");
        let number: u32 = said
            .trim()
            .parse()
            .unwrap_or_else(|e| panic!("Xvfb did not start: `{said}`: {e}"));
        let (connection, screen) =
            x11rb::connect(Some(&format!(":{number}"))).expect("a connection to Xvfb");
        let root = connection.setup().roots[screen].root;
        Display {
            xvfb: RefCell::new(xvfb),
            number,
            connection,
            root,
            links: tempfile::tempdir().expect("a folder for the server's link"),
        }
    }

    /// Ends the display, as one that crashed.
    fn stop(&self) {
        let mut xvfb = self.xvfb.borrow_mut();
        let _ = xvfb.kill();
        let _ = xvfb.wait();
    }

    /// The root's windows, the lowest first.
    fn windows(&self) -> Vec<u32> {
        let tree = self.connection.query_tree(self.root).expect("the windows");
        tree.reply().expect("the windows").children
    }

    pub(super) fn number(&self) -> u32 {
        self.number
    }

    /// The server under a name that says its display (`examples/contract-server.rs`).
    pub(super) fn link(&self, server: &Path, asked: &str) -> PathBuf {
        let link = self.links.path().join(format!("contract-server--{asked}"));
        std::os::unix::fs::symlink(server, &link).expect("a link to the server");
        link
    }

    fn atom(&self, name: &str) -> u32 {
        let cookie = self.connection.intern_atom(false, name.as_bytes());
        cookie.expect("an atom").reply().expect("an atom").atom
    }

    fn geometry(&self, window: u32) -> Option<(u32, u32)> {
        let geometry = self.connection.get_geometry(window).ok()?.reply().ok()?;
        Some((geometry.width.into(), geometry.height.into()))
    }

    /// Waits until `window` is `size`.
    pub(super) fn sized(&self, window: u64, size: (u32, u32)) {
        let window = u32::try_from(window).expect("an X window");
        until(&format!("window of size {size:?}"), || {
            (self.geometry(window) == Some(size)).then_some(())
        });
    }

    /// Waits until `window` is no window.
    pub(super) fn gone(&self, window: u64) {
        let window = u32::try_from(window).expect("an X window");
        until("the window goes", || {
            self.geometry(window).is_none().then_some(())
        });
    }

    fn mapped(&self, window: u32) -> bool {
        let attributes = self.connection.get_window_attributes(window);
        let attributes = attributes.ok().and_then(|cookie| cookie.reply().ok());
        attributes.is_some_and(|a| a.map_state == MapState::VIEWABLE)
    }

    fn property(&self, window: u32, name: u32) -> Vec<u8> {
        let property = self
            .connection
            .get_property(false, window, name, AtomEnum::ANY, 0, 1024)
            .expect("a property")
            .reply()
            .expect("a property");
        property.value
    }

    /// The next event of this connection's that `find` takes.
    fn event<T>(&self, what: &str, mut find: impl FnMut(Event) -> Option<T>) -> T {
        self.connection.flush().expect("flushed");
        until(what, || {
            while let Some(event) = self.connection.poll_for_event().expect("an event") {
                if let Some(found) = find(event) {
                    return Some(found);
                }
            }
            None
        })
    }

    /// A window inside `parent`, as a plugin's editor makes one over a connection of its own, marked as speaking
    /// XEmbed.
    fn plugin_window(&self, parent: u32) -> u32 {
        let window = self.connection.generate_id().expect("an id");
        self.connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                parent,
                0,
                0,
                100,
                100,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new()
                    .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::KEY_PRESS),
            )
            .expect("a window")
            .check()
            .expect("a window");
        let info = self.atom("_XEMBED_INFO");
        self.connection
            .change_property32(PropMode::REPLACE, window, info, info, &[0, 1])
            .expect("the mark");
        self.connection.flush().expect("flushed");
        window
    }

    /// Has this connection be the window manager: the others' requests to lay out a window come to it as events.
    fn manage(&self) {
        let redirect =
            ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_REDIRECT);
        self.connection
            .change_window_attributes(self.root, &redirect)
            .expect("a window manager")
            .check()
            .expect("a window manager");
    }

    /// Sizes `window`, as its window manager.
    fn give(&self, window: u32, size: (u32, u32)) {
        let aux = ConfigureWindowAux::new().width(size.0).height(size.1);
        self.connection
            .configure_window(window, &aux)
            .expect("a configure")
            .check()
            .expect("a configure");
    }

    /// The size that is next asked of `window`.
    fn requested(&self, window: u32) -> (u16, u16) {
        self.event("a request to size the window", |event| match event {
            Event::ConfigureRequest(r)
                if r.window == window && r.value_mask.contains(ConfigWindow::WIDTH) =>
            {
                Some((r.width, r.height))
            }
            _ => None,
        })
    }

    /// Denies a request: `window` is told it has `size`, which it has.
    fn say_size(&self, window: u32, size: (u16, u16)) {
        let event = ConfigureNotifyEvent {
            response_type: CONFIGURE_NOTIFY_EVENT,
            sequence: 0,
            event: window,
            window,
            above_sibling: x11rb::NONE,
            x: 0,
            y: 0,
            width: size.0,
            height: size.1,
            border_width: 0,
            override_redirect: false,
        };
        self.connection
            .send_event(false, window, EventMask::STRUCTURE_NOTIFY, event)
            .expect("told")
            .check()
            .expect("told");
    }

    /// The XEmbed message that comes next to `window`.
    fn told(&self, window: u32) -> u32 {
        let embed = self.atom("_XEMBED");
        self.event("an XEmbed message", |event| match event {
            Event::ClientMessage(m) if m.window == window && m.type_ == embed => {
                Some(m.data.as_data32()[1])
            }
            _ => None,
        })
    }

    fn keycode(&self, symbol: u32) -> u8 {
        let setup = self.connection.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let keys = self
            .connection
            .get_keyboard_mapping(first, last - first + 1)
            .expect("the keys")
            .reply()
            .expect("the keys");
        let per = usize::from(keys.keysyms_per_keycode);
        let at = keys.keysyms.chunks(per).position(|k| k[0] == symbol);
        first + u8::try_from(at.expect("a key")).expect("a key code")
    }

    /// Presses the key of the Latin letter `letter` on `window`, as the server is told of one.
    fn press(&self, window: u32, letter: u8) {
        let event = KeyPressEvent {
            response_type: KEY_PRESS_EVENT,
            detail: self.keycode(letter.into()),
            sequence: 0,
            time: x11rb::CURRENT_TIME,
            root: self.root,
            event: window,
            child: x11rb::NONE,
            root_x: 0,
            root_y: 0,
            event_x: 0,
            event_y: 0,
            state: KeyButMask::default(),
            same_screen: true,
        };
        self.connection
            .send_event(false, window, EventMask::KEY_PRESS, event)
            .expect("a key");
        self.connection.flush().expect("flushed");
    }

    /// The key code of the next key press `window` gets.
    fn pressed(&self, window: u32) -> u8 {
        self.event("a key", |event| match event {
            Event::KeyPress(key) if key.event == window => Some(key.detail),
            _ => None,
        })
    }

    /// Puts the pointer at this place of the root window.
    fn warp(&self, x: i16, y: i16) {
        self.connection
            .warp_pointer(x11rb::NONE, self.root, 0, 0, 0, 0, x, y)
            .expect("the pointer")
            .check()
            .expect("the pointer");
    }

    /// The window with the keyboard focus.
    fn focused(&self) -> u32 {
        let focus = self.connection.get_input_focus().expect("the focus");
        focus.reply().expect("the focus").focus
    }

    fn set_active(&self, window: u32) {
        let name = self.atom("_NET_ACTIVE_WINDOW");
        self.connection
            .change_property32(
                PropMode::REPLACE,
                self.root,
                name,
                AtomEnum::WINDOW,
                &[window],
            )
            .expect("the active window")
            .check()
            .expect("the active window");
    }

    /// The XEmbed messages `window` is sent until it is given a key press.
    fn told_until_a_key(&self, window: u32) -> Vec<u32> {
        let embed = self.atom("_XEMBED");
        let mut told = Vec::new();
        self.event("a key", |event| match event {
            Event::ClientMessage(m) if m.window == window && m.type_ == embed => {
                told.push(m.data.as_data32()[1]);
                None
            }
            Event::KeyPress(key) if key.event == window => Some(()),
            _ => None,
        });
        told
    }

    /// The place the next `ConfigureNotify` another client sends `window` says it is at.
    fn placed(&self, window: u32) -> (i16, i16) {
        self.event("a place", |event| match event {
            Event::ConfigureNotify(n) if n.window == window && n.response_type & 0x80 != 0 => {
                Some((n.x, n.y))
            }
            _ => None,
        })
    }

    fn focus(&self, window: u32) {
        self.connection
            .set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME)
            .expect("focus")
            .check()
            .expect("focus");
    }

    pub(super) fn set_dpi(&self, dpi: u32) {
        self.connection
            .change_property8(
                PropMode::REPLACE,
                self.root,
                AtomEnum::RESOURCE_MANAGER,
                AtomEnum::STRING,
                format!("Xft.dpi:\t{dpi}\n").as_bytes(),
            )
            .expect("the resources")
            .check()
            .expect("the resources");
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        self.stop();
    }
}

fn until<T>(what: &str, mut find: impl FnMut() -> Option<T>) -> T {
    let limit = Instant::now() + LIMIT;
    loop {
        if let Some(found) = find() {
            return found;
        }
        assert!(Instant::now() < limit, "{what}: never");
        std::thread::yield_now();
    }
}

/// `WM_DELETE_WINDOW`, which a window manager sends for its close button: the editor ends first, the window goes, and
/// the app is told, with no call to the server.
fn user_closes(context: &CaseContext<'_>, screen: &Screen) {
    let x = &screen.x;
    let mut loaded = plugin_with_wake(context);
    open(editor(&mut loaded.plugin));
    let handle = parent(transcripts(&mut loaded.plugin));
    let window = u32::try_from(handle).expect("an X window");
    let title = x.property(window, x.atom("_NET_WM_NAME"));
    assert_eq!(title, b"contract");
    assert!(x.mapped(window), "it is shown");
    let mut calls = Calls::new();
    calls.of(&mut loaded.plugin);

    let protocols = x.atom("WM_PROTOCOLS");
    let data = [x.atom("WM_DELETE_WINDOW"), x11rb::CURRENT_TIME, 0, 0, 0];
    let delete = ClientMessageEvent::new(32, window, protocols, data);
    x.connection
        .send_event(false, window, EventMask::NO_EVENT, delete)
        .expect("a delete");
    x.connection.flush().expect("flushed");

    loaded.hear(&Notice::EditorClosed);
    assert!(!editor(&mut loaded.plugin).is_open());
    x.gone(handle);
    assert_eq!(calls.of(&mut loaded.plugin), ended(context.format));
    open(editor(&mut loaded.plugin));
    close(loaded.plugin);
}

/// A size no step of the plugin's: `can_resize`, `adjust_size`, `set_size`, and the window takes the adjusted size.
fn user_resizes(context: &CaseContext<'_>, screen: &Screen) {
    let x = &screen.x;
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let handle = parent(transcripts(&mut plugin));
    let window = u32::try_from(handle).expect("an X window");
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    // Twice the same size: the window took the plugin's in between, so the second is answered as the first was.
    for _ in 0..2 {
        let dragged = ConfigureWindowAux::new().width(437).height(319);
        x.connection
            .configure_window(window, &dragged)
            .expect("a configure")
            .check()
            .expect("a configure");
        x.sized(handle, (430, 310));
        let mut made = Vec::new();
        until("the size is given", || {
            made.extend(calls.of(&mut plugin));
            made.contains(&(Kind::EditorSetSize, 430, 310.0))
                .then_some(())
        });
        assert!(made.contains(&(Kind::EditorAdjust, 437, 319.0)), "{made:?}");
    }
    close(plugin);
}

/// A window manager that keeps its own size (a tiling one): it denies each request and says its size again, as
/// ICCCM 4.1.5 has it. That size is answered once, and then the window is left alone.
fn kept_size(context: &CaseContext<'_>, screen: &Screen) {
    let x = &screen.x;
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let handle = parent(transcripts(&mut plugin));
    let window = u32::try_from(handle).expect("an X window");
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    x.manage();
    x.give(window, (1001, 701));
    assert_eq!(x.requested(window), (1000, 700), "the plugin's nearest");
    x.say_size(window, (1001, 701));
    // Another size behind it: the requests come in order, so the next is for this one.
    x.give(window, (437, 319));
    assert_eq!(x.requested(window), (430, 310));
    let mut made = Vec::new();
    until("the second size is given", || {
        made.extend(calls.of(&mut plugin));
        made.contains(&(Kind::EditorSetSize, 430, 310.0))
            .then_some(())
    });
    let adjusted = made.iter().filter(|call| call.0 == Kind::EditorAdjust);
    assert_eq!(adjusted.count(), 2, "one for each size: {made:?}");
    close(plugin);
}

/// XEmbed: a marked window made inside is told it is embedded and is mapped, hears of the focus, and gets the keys.
fn embedded(context: &CaseContext<'_>, screen: &Screen) {
    let x = &screen.x;
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let window = u32::try_from(parent(transcripts(&mut plugin))).expect("an X window");
    let child = x.plugin_window(window);
    assert_eq!(x.told(child), 0, "XEMBED_EMBEDDED_NOTIFY");
    until("the plugin's window is mapped", || {
        x.mapped(child).then_some(())
    });
    x.focus(window);
    assert_eq!(x.told(child), 1, "XEMBED_WINDOW_ACTIVATE");
    assert_eq!(x.told(child), 4, "XEMBED_FOCUS_IN");
    x.press(window, b'a');
    assert_eq!(x.pressed(child), x.keycode(b'a'.into()));
    close(plugin);
}

/// Inside the app's window, the pointer brings the keyboard with it while the app is the active window, and leaving
/// takes it back (as yabridge does).
fn pointer_focus(context: &CaseContext<'_>, screen: &Screen) {
    let x = &screen.x;
    x.warp(1900, 1000);
    let app = AppWindow::new(screen);
    let mut plugin = load(context);
    open_in(editor(&mut plugin), &app);
    let inside = u32::try_from(app.children()[0]).expect("an X window");
    let child = x.plugin_window(inside);
    assert_eq!(x.told(child), 0, "XEMBED_EMBEDDED_NOTIFY");
    until("the plugin's window is mapped", || {
        x.mapped(child).then_some(())
    });
    let window = u32::try_from(app.id()).expect("an X window");
    x.focus(window);

    // Another app's window is the active one. The key comes after the visit, so the visit has been seen when it does.
    x.set_active(x.root);
    x.warp(60, 70);
    x.warp(1900, 1000);
    x.press(inside, b'b');
    assert_eq!(x.told_until_a_key(child), [], "the focus stays away");
    assert_eq!(x.focused(), window);
    // The app's is: what the plugin is told from here to the key is of this visit alone.
    x.set_active(window);
    x.warp(60, 70);
    until("the focus comes", || (x.focused() == inside).then_some(()));
    x.press(inside, b'a');
    assert_eq!(x.told_until_a_key(child), [1, 4]);
    x.warp(1900, 1000);
    until("the focus goes back", || {
        (x.focused() == window).then_some(())
    });
    assert_eq!(x.told(child), 5, "XEMBED_FOCUS_OUT");
    assert_eq!(x.told(child), 2, "XEMBED_WINDOW_DEACTIVATE");

    // A visit that is over before the server hears of it: the grab lets nothing of the server's in between.
    x.connection.grab_server().expect("a grab");
    x.warp(60, 70);
    x.warp(1900, 1000);
    x.connection.ungrab_server().expect("the grab ends");
    x.press(inside, b'c');
    x.told_until_a_key(child);
    until("the focus goes back after a short visit", || {
        (x.focused() == window).then_some(())
    });
    close(plugin);
}

/// The plugin's window is sent its place on the root window when it is embedded and when the app's window moves.
fn place(context: &CaseContext<'_>, screen: &Screen) {
    let x = &screen.x;
    let app = AppWindow::new(screen);
    let mut plugin = load(context);
    open_in(editor(&mut plugin), &app);
    let inside = u32::try_from(app.children()[0]).expect("an X window");
    let child = x.plugin_window(inside);
    assert_eq!(x.placed(child), (50, 60));
    let window = u32::try_from(app.id()).expect("an X window");
    let moved = ConfigureWindowAux::new().x(200).y(100);
    x.connection
        .configure_window(window, &moved)
        .expect("moved")
        .check()
        .expect("moved");
    until("the new place", || {
        (x.placed(child) == (200, 100)).then_some(())
    });
    close(plugin);
}

fn open_in(mut editor: tutti_plugin_client::Editor<'_>, app: &AppWindow<'_>) {
    let opened = editor.open_in(&app.handle(), 1.0).wait_timeout(LIMIT);
    opened.unwrap_or_else(|e| panic!("open_in: {e}"));
}

/// VST 3 is told of the focus and the keys; a key its view takes goes no further.
fn focus_and_keys(context: &CaseContext<'_>, screen: &Screen) {
    let x = &screen.x;
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let window = u32::try_from(parent(transcripts(&mut plugin))).expect("an X window");
    let child = x.plugin_window(window);
    assert_eq!(x.told(child), 0, "XEMBED_EMBEDDED_NOTIFY");
    x.focus(window);
    x.press(window, b'h');
    x.press(window, b'a');
    // The first is the view's own.
    assert_eq!(x.pressed(child), x.keycode(b'a'.into()));
    assert!(!is_clap(context.format));
    let records = transcripts(&mut plugin);
    let heard: Vec<(Kind, u32, f64)> = records
        .last()
        .expect("a transcript")
        .records
        .iter()
        .filter(|r| matches!(r.kind, Kind::EditorFocus | Kind::EditorKey))
        .map(|r| (r.kind, r.id, r.value))
        .collect();
    assert_eq!(
        heard,
        [
            (Kind::EditorFocus, 1, 0.0),
            (Kind::EditorKey, u32::from(b'h'), 1.0),
            (Kind::EditorKey, u32::from(b'a'), 1.0),
        ]
    );
    close(plugin);
}

/// `Xft.dpi` over 96, when the editor opens and when it changes.
fn scale(context: &CaseContext<'_>, screen: &Screen) {
    let x = &screen.x;
    x.set_dpi(192);
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let mut calls = Calls::new();
    let made = calls.of(&mut plugin);
    assert!(made.contains(&(Kind::EditorScale, 0, 2.0)), "{made:?}");
    x.set_dpi(144);
    let mut made = Vec::new();
    until("the new scale", || {
        made.extend(calls.of(&mut plugin));
        made.contains(&(Kind::EditorScale, 0, 1.5)).then_some(())
    });
    close(plugin);
}

/// The window takes the size an editor has at the display's new scale, though the plugin asks for none.
fn scale_grows(context: &CaseContext<'_>, screen: &Screen) {
    let x = &screen.x;
    x.set_dpi(96);
    let mut plugin = load(context);
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_GROWS);
    open(editor(&mut plugin));
    let window = parent(transcripts(&mut plugin));
    x.sized(window, (400, 300));
    x.set_dpi(192);
    x.sized(window, (800, 600));
    close(plugin);
}

/// A server with no `DISPLAY`: a plugin loads and runs as with one, and `open` says there is none.
fn no_display(context: &CaseContext<'_>, screen: &Screen) {
    let server = screen.x.link(&screen.server, "no-display");
    let server = tutti_plugin_client::Server::spawn(
        server,
        tutti_plugin_client::Timeouts::new().with_spawn(LIMIT),
    )
    .wait()
    .unwrap_or_else(|e| panic!("the server does not start: {e}"));
    let context = &CaseContext {
        plugin_files: context.plugin_files,
        format: context.format,
        main: context.main,
        hosting: crate::Hosting::Server(&server),
    };
    let mut plugin = load(context);
    let error = answer(editor(&mut plugin).open_window("contract")).expect_err("no display");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    assert!(error.reason().contains("no display"), "{error}");
    assert!(!editor(&mut plugin).is_open());
    shut(editor(&mut plugin));
    let (mut controller, mut processor) = activate(context, plugin);
    run_a_block(context, &mut processor);
    let error =
        answer(active_editor(&mut controller).open_window("contract")).expect_err("no display");
    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
    run_a_block(context, &mut processor);
    end(controller, processor);
}

/// `gui.request_show`, `IComponentHandler2::requestOpenEditor`: the window there is comes to the front.
fn raised(context: &CaseContext<'_>, screen: &Screen) {
    let x = &screen.x;
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let window = u32::try_from(parent(transcripts(&mut plugin))).expect("an X window");
    let over = x.plugin_window(x.root);
    x.connection
        .map_window(over)
        .expect("mapped")
        .check()
        .expect("mapped");
    assert_eq!(x.windows().last(), Some(&over));
    trigger_plugin(&mut plugin, 0, trigger::OPEN_EDITOR);
    until("the window is raised", || {
        (x.windows().last() == Some(&window)).then_some(())
    });
    close(plugin);
}

/// The server's process is killed: the editor is not open, with no answer to wait for.
fn server_ends(context: &CaseContext<'_>, screen: &Screen) {
    let crate::Hosting::Server(server) = context.hosting else {
        panic!("a case of the server's");
    };
    let mut plugin = load(context);
    open(editor(&mut plugin));
    let handle = parent(transcripts(&mut plugin));
    server.kill();
    until("the editor is not open", || {
        (!editor(&mut plugin).is_open()).then_some(())
    });
    screen.gone(handle);
}

/// The display ends under the server: the editor is ended and told as closed, and the plugin goes on. No open is tried
/// after: the display's number is free again, for another case's to take.
fn display_goes(context: &CaseContext<'_>, screen: &Screen) {
    let mut loaded = plugin_with_wake(context);
    open(editor(&mut loaded.plugin));
    let mut calls = Calls::new();
    calls.of(&mut loaded.plugin);
    screen.x.stop();
    loaded.hear(&Notice::EditorClosed);
    assert!(!editor(&mut loaded.plugin).is_open());
    assert_eq!(calls.of(&mut loaded.plugin), ended(context.format));
    close(loaded.plugin);
}
