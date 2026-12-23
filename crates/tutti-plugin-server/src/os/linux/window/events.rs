//! What the X server says of the windows, made into the server's events.

use std::rc::{Rc, Weak};

use tutti_plugin_host::EditorSize;
use x11rb::protocol::Event as XEvent;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureNotifyEvent, ConnectionExt as _, DestroyNotifyEvent,
    FocusInEvent, InputFocus, KeyPressEvent, NotifyDetail, NotifyMode, PropertyNotifyEvent,
};

use super::display::Display;
use super::{
    FOCUS_IN, FOCUS_OUT, REQUEST_FOCUS, State, WINDOW_ACTIVATE, WINDOW_DEACTIVATE, Windows,
};
use crate::os::{Event, key_event};

impl Windows {
    pub(super) fn take(&mut self, display: &Display, event: XEvent, sequence: u64) {
        let heard = match event {
            XEvent::ClientMessage(message) => self.client_message(display, message),
            XEvent::ConfigureNotify(notify) => self.configured(notify, sequence),
            XEvent::CreateNotify(notify) => {
                if let Some(state) = self.state_of(notify.parent) {
                    state.adopt(notify.window);
                }
                None
            }
            XEvent::ReparentNotify(notify) => {
                if let Some(state) = self.state_of(notify.parent) {
                    state.adopt(notify.window);
                }
                self.moved(notify.window, true);
                None
            }
            XEvent::DestroyNotify(notify) => self.destroyed(notify),
            XEvent::EnterNotify(crossing) => {
                if let Some(state) = self.state_of(crossing.event)
                    && crossing.mode == NotifyMode::NORMAL
                    && crossing.detail != NotifyDetail::INFERIOR
                {
                    state.take_focus();
                }
                None
            }
            XEvent::LeaveNotify(crossing) => {
                if let Some(state) = self.state_of(crossing.event)
                    && crossing.mode == NotifyMode::NORMAL
                    && crossing.detail != NotifyDetail::INFERIOR
                {
                    state.give_focus_back();
                }
                None
            }
            XEvent::PropertyNotify(notify) => {
                self.property_changed(display, notify);
                None
            }
            XEvent::FocusIn(focus) | XEvent::FocusOut(focus) => self.focus_changed(focus),
            XEvent::KeyPress(key) | XEvent::KeyRelease(key) => self.key_typed(display, key),
            _ => None,
        };
        if let Some((state, event)) = heard {
            self.events.push_back((u64::from(state.id), event));
        }
    }

    /// The window of the server's that X knows as `id`.
    fn state_of(&self, id: u32) -> Option<Rc<State>> {
        self.state(u64::from(id))
    }

    fn client_message(
        &self,
        display: &Display,
        message: ClientMessageEvent,
    ) -> Option<(Rc<State>, Event)> {
        let atoms = &display.atoms;
        let state = self.state_of(message.window)?;
        let data = message.data.as_data32();
        if message.type_ == atoms.WM_PROTOCOLS && data[0] == atoms.WM_DELETE_WINDOW {
            return Some((state, Event::Close));
        }
        if message.type_ == atoms._XEMBED && data[1] == REQUEST_FOCUS {
            let _ = display.connection.set_input_focus(
                InputFocus::PARENT,
                state.id,
                x11rb::CURRENT_TIME,
            );
            state.tell_child(FOCUS_IN, 0, 0);
        }
        None
    }

    fn configured(
        &self,
        notify: ConfigureNotifyEvent,
        sequence: u64,
    ) -> Option<(Rc<State>, Event)> {
        self.moved(notify.window, false);
        let state = self.state_of(notify.window)?;
        let size = (u32::from(notify.width), u32::from(notify.height));
        if sequence < state.asked.get() {
            return None;
        }
        let corrected = state.corrected.get();
        if size == state.size.get() {
            if corrected != Some(size) {
                state.corrected.set(None);
            }
            return None;
        }
        state.size.set(size);
        // It has been answered, and another answer would only bring it again.
        if corrected == Some(size) {
            return None;
        }
        state.corrected.set(None);
        Some((state, Event::Resized(EditorSize::new(size.0, size.1))))
    }

    fn destroyed(&self, notify: DestroyNotifyEvent) -> Option<(Rc<State>, Event)> {
        // With the app's window, to which it then answers no longer.
        if let Some(state) = self.state_of(notify.window)
            && state.inside.is_some()
        {
            state.gone.set(true);
            state.child.set(0);
            state.embedded.set(false);
            return Some((state, Event::Close));
        }
        if let Some(state) = self.state_of(notify.event)
            && state.child.get() == notify.window
        {
            state.child.set(0);
            state.embedded.set(false);
        }
        None
    }

    fn property_changed(&mut self, display: &Display, notify: PropertyNotifyEvent) {
        if notify.window == display.root {
            if notify.atom == u32::from(AtomEnum::RESOURCE_MANAGER) {
                let scale = display.read_scale();
                if scale.to_bits() != display.scale.replace(scale).to_bits() {
                    let windows = self.windows.iter().filter_map(Weak::upgrade);
                    self.events
                        .extend(windows.map(|w| (u64::from(w.id), Event::Scale(scale))));
                }
            }
        } else if notify.atom == display.atoms._XEMBED_INFO {
            let windows = self.windows.iter().filter_map(Weak::upgrade);
            for state in windows.filter(|w| w.child.get() == notify.window) {
                state.embed();
            }
        }
    }

    fn focus_changed(&self, focus: FocusInEvent) -> Option<(Rc<State>, Event)> {
        let state = self.state_of(focus.event)?;
        // A grab's focus events and those of the focus moving inside the window change nothing.
        if focus.mode == NotifyMode::GRAB
            || focus.mode == NotifyMode::UNGRAB
            || focus.detail == NotifyDetail::INFERIOR
            || focus.detail == NotifyDetail::POINTER
        {
            return None;
        }
        let focused = focus.response_type & 0x7f == x11rb::protocol::xproto::FOCUS_IN_EVENT;
        if state.focused.replace(focused) == focused {
            return None;
        }
        if focused {
            state.tell_child(WINDOW_ACTIVATE, 0, 0);
            state.tell_child(FOCUS_IN, 0, 0);
        } else {
            state.tell_child(FOCUS_OUT, 0, 0);
            state.tell_child(WINDOW_DEACTIVATE, 0, 0);
        }
        Some((state, Event::Focus(focused)))
    }

    fn key_typed(&mut self, display: &Display, key: KeyPressEvent) -> Option<(Rc<State>, Event)> {
        let state = self.state_of(key.event)?;
        let down = key.response_type & 0x7f == x11rb::protocol::xproto::KEY_PRESS_EVENT;
        state.key.set(Some((down, key)));
        let Some((name, numpad)) = display.key(&key) else {
            // A key with no name here is the plugin window's alone.
            self.unhandled(u64::from(state.id));
            return None;
        };
        let mask = u16::from(key.state);
        let modifiers = [mask & 1, mask & 4, mask & 8, mask & 64].map(|bit| bit != 0);
        Some((state, Event::Key(key_event(name, down, modifiers, numpad))))
    }
}
