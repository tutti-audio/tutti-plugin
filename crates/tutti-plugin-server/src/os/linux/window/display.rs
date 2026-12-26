//! The connection to the X display, and what is read of the display over it: its atoms, scale and
//! keyboard.

use std::cell::Cell;
use std::io;

use tutti_plugin_host::keyboard_types::{Key, NamedKey};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, KeyPressEvent,
};
use x11rb::rust_connection::RustConnection;

x11rb::atom_manager! {
    pub(super) Atoms: AtomsCookie {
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

pub(super) struct Display {
    pub(super) connection: RustConnection,
    pub(super) root: u32,
    pub(super) atoms: Atoms,
    pub(super) scale: Cell<f64>,
    /// The keyboard's symbols: the first key code, the symbols of each and the symbols themselves.
    keys: (u8, usize, Vec<u32>),
}

impl Display {
    pub(super) fn connect() -> io::Result<Display> {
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
    pub(super) fn read_scale(&self) -> f64 {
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
    pub(super) fn key(&self, event: &KeyPressEvent) -> Option<(Key, bool)> {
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
