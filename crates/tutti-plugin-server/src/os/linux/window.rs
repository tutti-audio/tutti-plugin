//! The editor windows on X11, over a connection of the server's own, made for the first window.
//!
//! `gui.h` and `iplugview.h` ask that the window an editor is put in speaks XEmbed: a window the plugin makes inside it
//! and marks with `_XEMBED_INFO` is told it is embedded and mapped, hears of the window's focus, and gets the keys the
//! window gets, as the VST 3 SDK's sample host does it. A plugin's window without the mark is its own to map.
//!
//! The display's scale is `Xft.dpi` of the root window's resources over 96, which desktops set, and is read again
//! when they change.

use std::cell::Cell;
use std::collections::VecDeque;
use std::io;
use std::os::fd::AsRawFd as _;
use std::rc::{Rc, Weak};

use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, WindowHandle, XlibWindowHandle,
};
use tutti_plugin_host::keyboard_types::{Key, NamedKey};
use tutti_plugin_host::{EditorSize, FdEvents};
use x11rb::COPY_DEPTH_FROM_PARENT;
use x11rb::connection::Connection as _;
use x11rb::properties::WmSizeHints;
use x11rb::protocol::Event as XEvent;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConfigureWindowAux,
    ConnectionExt as _, CreateWindowAux, EventMask, InputFocus, KeyPressEvent, NotifyDetail,
    NotifyMode, PropMode, StackMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::os::unix::Descriptor;
use crate::os::{Event, WindowId, key_event};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_PROTOCOLS,
        WM_DELETE_WINDOW,
        UTF8_STRING,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_ACTIVE_WINDOW,
        _XEMBED,
        _XEMBED_INFO,
    }
}

/// The XEmbed messages the server sends and takes.
const EMBEDDED_NOTIFY: u32 = 0;
const WINDOW_ACTIVATE: u32 = 1;
const WINDOW_DEACTIVATE: u32 = 2;
const REQUEST_FOCUS: u32 = 3;
const FOCUS_IN: u32 = 4;
const FOCUS_OUT: u32 = 5;
/// The version of XEmbed spoken.
const XEMBED_VERSION: u32 = 0;

/// The largest side of an X window.
const SIDE: u32 = 32767;

struct Display {
    connection: RustConnection,
    root: u32,
    atoms: Atoms,
    scale: Cell<f64>,
    /// The keyboard's symbols: the first key code, the symbols of each and the symbols themselves.
    keys: (u8, usize, Vec<u32>),
}

struct State {
    display: Rc<Display>,
    id: u32,
    /// The size the server last gave or was last told.
    size: Cell<(u32, u32)>,
    /// The request that gave the last size: what the server says of the window before it is of an earlier one.
    asked: Cell<u64>,
    resizable: Cell<bool>,
    focused: Cell<bool>,
    /// The window the plugin made inside, 0 for none.
    child: Cell<u32>,
    embedded: Cell<bool>,
    /// The last key that reached the window, for the plugin's window if the plugin does not take it.
    key: Cell<Option<(bool, KeyPressEvent)>>,
}

#[derive(Default)]
pub(crate) struct Windows {
    display: Option<Rc<Display>>,
    windows: Vec<Weak<State>>,
    events: VecDeque<(WindowId, Event)>,
}

pub(crate) struct Window(Rc<State>);

impl Windows {
    pub(crate) fn new() -> Windows {
        Windows::default()
    }

    pub(crate) fn create(&mut self, title: &str) -> io::Result<Window> {
        let display = match &self.display {
            Some(display) => Rc::clone(display),
            None => {
                let display = Rc::new(Display::connect()?);
                self.display = Some(Rc::clone(&display));
                display
            }
        };
        let state = Rc::new(State::create(display, title)?);
        self.windows.retain(|window| window.strong_count() > 0);
        self.windows.push(Rc::downgrade(&state));
        Ok(Window(state))
    }

    pub(crate) fn poll(&mut self) -> Option<(WindowId, Event)> {
        loop {
            if let Some(event) = self.events.pop_front() {
                return Some(event);
            }
            let display = Rc::clone(self.display.as_ref()?);
            match display.connection.poll_for_event_with_sequence() {
                Ok(Some((event, sequence))) => self.take(&display, event, sequence),
                Ok(None) => {
                    let _ = display.connection.flush();
                    return None;
                }
                Err(_) => {
                    // The display is gone, and every window with it.
                    self.display = None;
                    for window in self.windows.drain(..).filter_map(|w| w.upgrade()) {
                        self.events.push_back((u64::from(window.id), Event::Close));
                    }
                    return self.events.pop_front();
                }
            }
        }
    }

    pub(crate) fn unhandled(&mut self, window: WindowId) {
        if let Some(state) = self.state(window)
            && let Some((down, mut key)) = state.key.take()
            && state.embedded.get()
        {
            key.event = state.child.get();
            key.child = x11rb::NONE;
            let mask = if down {
                EventMask::KEY_PRESS
            } else {
                EventMask::KEY_RELEASE
            };
            let display = &state.display;
            let _ = display
                .connection
                .send_event(false, state.child.get(), mask, key);
            let _ = display.connection.flush();
        }
    }

    /// The connection, to be read when the server says something.
    pub(crate) fn watch<K>(&self, key: K, watch: &mut Vec<(K, Descriptor)>) {
        watch.extend(self.display.as_ref().map(|display| {
            let descriptor = Descriptor {
                fd: display.connection.stream().as_raw_fd(),
                events: FdEvents::READ,
            };
            (key, descriptor)
        }));
    }

    fn state(&self, window: WindowId) -> Option<Rc<State>> {
        self.windows
            .iter()
            .filter_map(Weak::upgrade)
            .find(|state| u64::from(state.id) == window)
    }

    fn take(&mut self, display: &Display, event: XEvent, sequence: u64) {
        let atoms = &display.atoms;
        let window_of = |id: u32| self.state(u64::from(id));
        let (state, event) = match event {
            XEvent::ClientMessage(message) => {
                let Some(state) = window_of(message.window) else {
                    return;
                };
                let data = message.data.as_data32();
                if message.type_ == atoms.WM_PROTOCOLS && data[0] == atoms.WM_DELETE_WINDOW {
                    (state, Event::Close)
                } else {
                    if message.type_ == atoms._XEMBED && data[1] == REQUEST_FOCUS {
                        let _ = display.connection.set_input_focus(
                            InputFocus::PARENT,
                            state.id,
                            x11rb::CURRENT_TIME,
                        );
                        state.tell_child(FOCUS_IN, 0, 0);
                    }
                    return;
                }
            }
            XEvent::ConfigureNotify(notify) => {
                let Some(state) = window_of(notify.window) else {
                    return;
                };
                let size = (u32::from(notify.width), u32::from(notify.height));
                if sequence < state.asked.get() || size == state.size.get() {
                    return;
                }
                state.size.set(size);
                (state, Event::Resized(EditorSize::new(size.0, size.1)))
            }
            XEvent::CreateNotify(notify) => {
                if let Some(state) = window_of(notify.parent) {
                    state.adopt(notify.window);
                }
                return;
            }
            XEvent::ReparentNotify(notify) => {
                if let Some(state) = window_of(notify.parent) {
                    state.adopt(notify.window);
                }
                return;
            }
            XEvent::DestroyNotify(notify) => {
                if let Some(state) = window_of(notify.event)
                    && state.child.get() == notify.window
                {
                    state.child.set(0);
                    state.embedded.set(false);
                }
                return;
            }
            XEvent::PropertyNotify(notify) => {
                if notify.window == display.root {
                    if notify.atom == u32::from(AtomEnum::RESOURCE_MANAGER) {
                        let scale = display.read_scale();
                        if scale.to_bits() != display.scale.replace(scale).to_bits() {
                            let windows = self.windows.iter().filter_map(Weak::upgrade);
                            self.events
                                .extend(windows.map(|w| (u64::from(w.id), Event::Scale(scale))));
                        }
                    }
                } else if notify.atom == atoms._XEMBED_INFO {
                    let windows = self.windows.iter().filter_map(Weak::upgrade);
                    for state in windows.filter(|w| w.child.get() == notify.window) {
                        state.embed();
                    }
                }
                return;
            }
            XEvent::FocusIn(focus) | XEvent::FocusOut(focus) => {
                let Some(state) = window_of(focus.event) else {
                    return;
                };
                // A grab's focus events and those of the focus moving inside the window change nothing.
                if focus.mode == NotifyMode::GRAB
                    || focus.mode == NotifyMode::UNGRAB
                    || focus.detail == NotifyDetail::INFERIOR
                    || focus.detail == NotifyDetail::POINTER
                {
                    return;
                }
                let focused = focus.response_type & 0x7f == x11rb::protocol::xproto::FOCUS_IN_EVENT;
                if state.focused.replace(focused) == focused {
                    return;
                }
                if focused {
                    state.tell_child(WINDOW_ACTIVATE, 0, 0);
                    state.tell_child(FOCUS_IN, 0, 0);
                } else {
                    state.tell_child(FOCUS_OUT, 0, 0);
                    state.tell_child(WINDOW_DEACTIVATE, 0, 0);
                }
                (state, Event::Focus(focused))
            }
            XEvent::KeyPress(key) | XEvent::KeyRelease(key) => {
                let Some(state) = window_of(key.event) else {
                    return;
                };
                let down = key.response_type & 0x7f == x11rb::protocol::xproto::KEY_PRESS_EVENT;
                state.key.set(Some((down, key)));
                let Some((name, numpad)) = display.key(&key) else {
                    // A key with no name here is the plugin window's alone.
                    self.unhandled(u64::from(state.id));
                    return;
                };
                let mask = u16::from(key.state);
                let held = [mask & 1, mask & 4, mask & 8, mask & 64].map(|bit| bit != 0);
                (state, Event::Key(key_event(name, down, held, numpad)))
            }
            _ => return,
        };
        self.events.push_back((u64::from(state.id), event));
    }
}

impl Display {
    fn connect() -> io::Result<Display> {
        let failed = |e: &dyn std::fmt::Display| io::Error::other(format!("no display: {e}"));
        let (connection, screen) = x11rb::connect(None).map_err(|e| failed(&e))?;
        let setup = connection.setup();
        let root = setup.roots[screen].root;
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let keys = connection
            .get_keyboard_mapping(first, last - first + 1)
            .map_err(|e| failed(&e))?
            .reply()
            .map_err(|e| failed(&e))?;
        let atoms = Atoms::new(&connection)
            .map_err(|e| failed(&e))?
            .reply()
            .map_err(|e| failed(&e))?;
        // For the resources, where the scale is.
        connection
            .change_window_attributes(
                root,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .map_err(|e| failed(&e))?;
        let display = Display {
            connection,
            root,
            atoms,
            scale: Cell::new(1.0),
            keys: (first, usize::from(keys.keysyms_per_keycode), keys.keysyms),
        };
        display.scale.set(display.read_scale());
        Ok(display)
    }

    /// `Xft.dpi` over 96, 1 without it.
    fn read_scale(&self) -> f64 {
        let resources = self
            .connection
            .get_property(
                false,
                self.root,
                AtomEnum::RESOURCE_MANAGER,
                AtomEnum::STRING,
                0,
                1 << 20,
            )
            .ok()
            .and_then(|cookie| cookie.reply().ok());
        resources
            .and_then(|resources| {
                String::from_utf8_lossy(&resources.value)
                    .lines()
                    .find_map(|line| line.strip_prefix("Xft.dpi:")?.trim().parse::<f64>().ok())
            })
            .map(|dpi| dpi / 96.0)
            .filter(|scale| scale.is_normal() && *scale > 0.0)
            .unwrap_or(1.0)
    }

    /// The name of a key, and whether it is on the number pad.
    fn key(&self, event: &KeyPressEvent) -> Option<(Key, bool)> {
        let (first, per, symbols) = &self.keys;
        let at = usize::from(event.detail.checked_sub(*first)?) * per;
        let shift = usize::from(u16::from(event.state) & 1 != 0);
        let symbol = [shift, 0]
            .into_iter()
            .filter(|&column| column < *per)
            .filter_map(|column| symbols.get(at + column).copied())
            .find(|&symbol| symbol != 0)?;
        let named = |key| Some((Key::Named(key), false));
        match symbol {
            0x20..=0x7e | 0xa0..=0xff => char_key(symbol, false),
            0x0100_0100..=0x0110_ffff => char_key(symbol - 0x0100_0000, false),
            0xffb0..=0xffb9 => char_key(symbol - 0xffb0 + u32::from('0'), true),
            0xff8d => Some((Key::Named(NamedKey::Enter), true)),
            0xff08 => named(NamedKey::Backspace),
            0xff09 => named(NamedKey::Tab),
            0xff0d => named(NamedKey::Enter),
            0xff1b => named(NamedKey::Escape),
            0xff50 => named(NamedKey::Home),
            0xff51 => named(NamedKey::ArrowLeft),
            0xff52 => named(NamedKey::ArrowUp),
            0xff53 => named(NamedKey::ArrowRight),
            0xff54 => named(NamedKey::ArrowDown),
            0xff55 => named(NamedKey::PageUp),
            0xff56 => named(NamedKey::PageDown),
            0xff57 => named(NamedKey::End),
            0xff63 => named(NamedKey::Insert),
            0xffbe..=0xffc9 => named(function_key(symbol - 0xffbe)?),
            0xffe1 | 0xffe2 => named(NamedKey::Shift),
            0xffe3 | 0xffe4 => named(NamedKey::Control),
            0xffe9 | 0xffea => named(NamedKey::Alt),
            0xffeb | 0xffec => named(NamedKey::Meta),
            0xffff => named(NamedKey::Delete),
            _ => None,
        }
    }
}

fn char_key(code: u32, numpad: bool) -> Option<(Key, bool)> {
    char::from_u32(code).map(|c| (Key::Character(c.to_string()), numpad))
}

/// F1 for 0 to F12 for 11.
fn function_key(n: u32) -> Option<NamedKey> {
    use NamedKey as N;
    let keys = [
        N::F1,
        N::F2,
        N::F3,
        N::F4,
        N::F5,
        N::F6,
        N::F7,
        N::F8,
        N::F9,
        N::F10,
        N::F11,
        N::F12,
    ];
    keys.get(usize::try_from(n).ok()?).copied()
}

impl State {
    fn create(display: Rc<Display>, title: &str) -> io::Result<State> {
        let failed =
            |e: &dyn std::fmt::Display| io::Error::other(format!("no window was made: {e}"));
        let connection = &display.connection;
        let atoms = &display.atoms;
        let id = connection.generate_id().map_err(|e| failed(&e))?;
        let events = EventMask::STRUCTURE_NOTIFY
            | EventMask::SUBSTRUCTURE_NOTIFY
            | EventMask::FOCUS_CHANGE
            | EventMask::KEY_PRESS
            | EventMask::KEY_RELEASE;
        connection
            .create_window(
                COPY_DEPTH_FROM_PARENT,
                id,
                display.root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new()
                    .background_pixel(0)
                    .event_mask(events),
            )
            .map_err(|e| failed(&e))?
            .check()
            .map_err(|e| failed(&e))?;
        for (property, kind) in [
            (u32::from(AtomEnum::WM_NAME), u32::from(AtomEnum::STRING)),
            (atoms._NET_WM_NAME, atoms.UTF8_STRING),
        ] {
            let _ = connection.change_property8(
                PropMode::REPLACE,
                id,
                property,
                kind,
                title.as_bytes(),
            );
        }
        let _ = connection.change_property8(
            PropMode::REPLACE,
            id,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"tutti-plugin-server\0tutti-plugin-server\0",
        );
        let _ = connection.change_property32(
            PropMode::REPLACE,
            id,
            atoms._NET_WM_PID,
            AtomEnum::CARDINAL,
            &[std::process::id()],
        );
        let _ = connection.change_property32(
            PropMode::REPLACE,
            id,
            atoms.WM_PROTOCOLS,
            AtomEnum::ATOM,
            &[atoms.WM_DELETE_WINDOW],
        );
        // The plugin reaches the window over a connection of its own, so the server has it before the plugin hears of
        // it.
        connection.sync().map_err(|e| failed(&e))?;
        Ok(State {
            display,
            id,
            size: Cell::new((1, 1)),
            asked: Cell::new(0),
            resizable: Cell::new(false),
            focused: Cell::new(false),
            child: Cell::new(0),
            embedded: Cell::new(false),
            key: Cell::new(None),
        })
    }

    /// Takes `window`, made inside this one, as the plugin's.
    fn adopt(&self, window: u32) {
        self.child.set(window);
        self.embedded.set(false);
        // Its mark may come after it.
        let _ = self.display.connection.change_window_attributes(
            window,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        );
        self.embed();
    }

    /// Embeds the plugin's window, once it has the mark of one that speaks XEmbed.
    fn embed(&self) {
        let child = self.child.get();
        if child == 0 || self.embedded.get() {
            return;
        }
        let connection = &self.display.connection;
        let info = self.display.atoms._XEMBED_INFO;
        let marked = connection
            .get_property(false, child, info, AtomEnum::ANY, 0, 2)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|property| property.value_len > 0);
        if !marked {
            return;
        }
        self.embedded.set(true);
        self.tell_child(EMBEDDED_NOTIFY, self.id, XEMBED_VERSION);
        let _ = connection.map_window(child);
        if self.focused.get() {
            self.tell_child(WINDOW_ACTIVATE, 0, 0);
            self.tell_child(FOCUS_IN, 0, 0);
        }
    }

    fn tell_child(&self, message: u32, data1: u32, data2: u32) {
        if !self.embedded.get() {
            return;
        }
        let child = self.child.get();
        let data = [x11rb::CURRENT_TIME, message, 0, data1, data2];
        let event = ClientMessageEvent::new(32, child, self.display.atoms._XEMBED, data);
        let _ = self
            .display
            .connection
            .send_event(false, child, EventMask::NO_EVENT, event);
    }

    /// A window that does not resize says so to the window manager by holding its size at both ends.
    fn hint(&self) {
        let (width, height) = self.size.get();
        let mut hints = WmSizeHints::new();
        if !self.resizable.get() {
            let side = |n| i32::try_from(n).unwrap_or(i32::MAX);
            let size = Some((side(width), side(height)));
            hints.min_size = size;
            hints.max_size = size;
        }
        let _ = hints.set_normal_hints(&self.display.connection, self.id);
    }
}

impl Window {
    pub(crate) fn id(&self) -> WindowId {
        u64::from(self.0.id)
    }

    pub(crate) fn scale(&self) -> f64 {
        self.0.display.scale.get()
    }

    /// False for a size no X window has.
    pub(crate) fn resize(&self, size: EditorSize) -> bool {
        let sides = 1..=SIDE;
        if !sides.contains(&size.width) || !sides.contains(&size.height) {
            return false;
        }
        let state = &self.0;
        state.size.set((size.width, size.height));
        state.hint();
        let aux = ConfigureWindowAux::new()
            .width(size.width)
            .height(size.height);
        let Ok(cookie) = state.display.connection.configure_window(state.id, &aux) else {
            return false;
        };
        state.asked.set(cookie.sequence_number());
        // Before the plugin draws over its own connection.
        state.display.connection.sync().is_ok()
    }

    pub(crate) fn resizable(&self) -> bool {
        self.0.resizable.get()
    }

    pub(crate) fn set_resizable(&self, resizable: bool) {
        self.0.resizable.set(resizable);
        self.0.hint();
    }

    /// Maps the window, above the others, and asks the window manager to activate it (EWMH).
    pub(crate) fn show(&self) {
        let state = &self.0;
        let display = &state.display;
        let connection = &display.connection;
        let _ = connection.map_window(state.id);
        let above = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
        let _ = connection.configure_window(state.id, &above);
        let data = [1, x11rb::CURRENT_TIME, 0, 0, 0];
        let activate =
            ClientMessageEvent::new(32, state.id, display.atoms._NET_ACTIVE_WINDOW, data);
        let _ = connection.send_event(
            false,
            display.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            activate,
        );
        let _ = connection.flush();
    }
}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::Xlib(XlibWindowHandle::new(self.0.id.into()));
        // SAFETY: the window exists for as long as `self` does, which the handle borrows.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let _ = self.display.connection.destroy_window(self.id);
        let _ = self.display.connection.flush();
    }
}
