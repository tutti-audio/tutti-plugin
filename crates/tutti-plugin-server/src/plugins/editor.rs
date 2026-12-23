//! The plugins' editors, each in a window of the server's.
//!
//! The order of the calls is `gui.h`'s and the SDK's sample host's, which `tutti-plugin-host` follows inside its
//! `open_sized`: the editor is made and given the scale, asked for its size and whether it resizes, the window is given
//! that size, the editor is put in it, and then the window is shown. It goes the other way round at the end: the editor
//! first, then the window.

use std::cell::RefCell;
use std::rc::Rc;

use raw_window_handle::{HandleError, HasWindowHandle, WindowHandle};
use tutti_plugin_client::wire::{Answer, Message};
use tutti_plugin_client::{Error, ErrorKind, InstanceId, Notice};
use tutti_plugin_host::{Editor, EditorSize};

use crate::os::{self, Event, WindowId};
use crate::plugins::{Instance, Plugins, State, closed};

/// The window of one plugin's editor, while it is open: the server's, and what the plugin's own resizes reach.
pub(super) type Slot = Rc<RefCell<Option<Rc<os::Window>>>>;

/// The most events of the windows taken in one pass.
const EVENTS: usize = 100;

/// The window as the host keeps it, which so outlives the editor in it.
struct Parent(Rc<os::Window>);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        self.0.window_handle()
    }
}

/// What a plugin's resize of its editor does: the window takes the size at once, and the plugin is told whether it did.
pub(super) fn resize(slot: Slot) -> impl FnMut(EditorSize) -> bool + 'static {
    move |size| {
        slot.borrow()
            .as_ref()
            .is_some_and(|window| window.resize(size))
    }
}

impl Instance {
    /// `None` for a plugin without one, and once the app has dropped the controller.
    fn editor(&mut self) -> Option<Editor<'_>> {
        match &mut self.state {
            State::Inactive(plugin) => plugin.editor(),
            State::Active(active) => active.controller.as_mut()?.editor(),
        }
    }
}

impl Plugins {
    fn editor(&mut self, id: InstanceId) -> Option<Editor<'_>> {
        self.plugins.get_mut(&id)?.editor()
    }

    fn window(&self, id: InstanceId) -> Option<Rc<os::Window>> {
        self.plugins.get(&id)?.window.borrow().clone()
    }

    fn of(&self, window: WindowId) -> Option<InstanceId> {
        self.plugins.iter().find_map(|(&id, instance)| {
            let slot = instance.window.borrow();
            (slot.as_ref()?.id() == window).then_some(id)
        })
    }

    pub(super) fn open_editor(&mut self, id: InstanceId, title: &str) -> Result<Answer, Error> {
        let instance = self.plugins.get_mut(&id).ok_or_else(|| closed("open"))?;
        let slot = Rc::clone(&instance.window);
        let Some(mut editor) = instance.editor() else {
            return Err(Error::new(
                ErrorKind::Unsupported,
                "open: the plugin has no editor",
            ));
        };
        // A window without an editor is one that is yet to be closed.
        if editor.is_open() || slot.borrow().is_some() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "open: the editor is open already",
            ));
        }
        let window = self
            .windows
            .create(title)
            .map(Rc::new)
            .map_err(|e| Error::new(ErrorKind::Unsupported, format!("open: {e}")))?;
        // There before the plugin is called: it may resize from inside any call.
        *slot.borrow_mut() = Some(Rc::clone(&window));
        let opened = editor.open_sized(
            Parent(Rc::clone(&window)),
            window.scale(),
            |size, resizable| {
                window.set_resizable(resizable);
                window.resize(size);
            },
        );
        if let Err(error) = opened {
            let left = slot.borrow_mut().take();
            drop(left);
            return Err(error);
        }
        window.set_resizable(editor.can_resize());
        // What it is now, attached: a plugin without a size before has one, and one may have changed it.
        if let Ok(size) = editor.size() {
            window.resize(size);
        }
        window.show();
        self.tell(&Message::Editor {
            plugin: id,
            open: true,
        });
        Ok(Answer::EditorOpened)
    }

    /// Records that the editor of `id` is closed, for [`finish`](Plugins::finish) to end.
    fn closed_editor(&mut self, id: InstanceId) {
        if !self.closing.contains(&id) {
            self.closing.push(id);
        }
    }

    /// Ends the editor of `id` and takes its window down. Not inside a wait ([`Served`](crate::os::Served)).
    pub(super) fn close_editor(&mut self, id: InstanceId) {
        let Some(instance) = self.plugins.get_mut(&id) else {
            return;
        };
        // Out of the slot first: a resize from inside the close is refused.
        let Some(window) = instance.window.borrow_mut().take() else {
            return;
        };
        if let Some(mut editor) = instance.editor() {
            editor.close();
        }
        drop(window);
        self.tell(&Message::Editor {
            plugin: id,
            open: false,
        });
    }

    /// Does what `notices` of `id` ask of its window, and drops those that were the server's alone to answer.
    pub(super) fn editor_notices(&mut self, id: InstanceId, notices: &mut Vec<Notice>) {
        notices.retain(|notice| match *notice {
            // Asked off the main thread, so not through the resize of the load.
            Notice::EditorResize(size) => {
                if let Some(window) = self.window(id)
                    && window.resize(size)
                    && let Some(mut editor) = self.editor(id)
                {
                    let _ = editor.set_size(size);
                }
                false
            }
            // `gui.h`: after `closed` the host closes, and destroys an editor the plugin says is destroyed. The client
            // is told once that is done.
            Notice::EditorClosed => {
                self.closed_editor(id);
                false
            }
            Notice::EditorRequested => {
                if let Some(window) = self.window(id) {
                    window.show();
                }
                true
            }
            _ => true,
        });
    }

    /// Takes what happened to the windows since the last look; true when there may be more.
    pub(crate) fn windows(&mut self) -> bool {
        for _ in 0..EVENTS {
            let Some((window, event)) = self.windows.poll() else {
                return false;
            };
            let key = matches!(event, Event::Key(_));
            if !self.event(window, event) && key {
                self.windows.unhandled(window);
            }
        }
        true
    }

    /// Tells the plugin of `window` what happened to it; true for a key the plugin took.
    pub(crate) fn event(&mut self, window: WindowId, event: Event) -> bool {
        let Some(id) = self.of(window) else {
            return false;
        };
        let handled = match event {
            Event::Close => {
                self.closed_editor(id);
                false
            }
            Event::Resized(asked) => {
                let size = self.sizing(window, asked);
                if let Some(window) = self.window(id) {
                    if size != asked {
                        window.resize(size);
                    }
                    if window.resizable()
                        && let Some(mut editor) = self.editor(id)
                    {
                        let _ = editor.set_size(size);
                    }
                }
                false
            }
            Event::Scale(scale) => {
                if let Some(window) = self.window(id)
                    && let Some(mut editor) = self.editor(id)
                    && editor.set_scale(scale).is_ok()
                    && let Ok(size) = editor.size()
                {
                    window.resize(size);
                }
                false
            }
            Event::Focus(focused) => {
                if let Some(mut editor) = self.editor(id) {
                    editor.focus(focused);
                }
                false
            }
            Event::Key(event) => self.editor(id).is_some_and(|mut e| e.key(&event)),
        };
        // What the plugin raised on this thread runs no wake.
        self.notices(id);
        handled
    }

    /// The size the window is to have, its user asking for `asked`: the plugin's nearest (`can_resize`,
    /// `adjust_size`), or the one it has when it does not resize.
    pub(crate) fn sizing(&mut self, window: WindowId, asked: EditorSize) -> EditorSize {
        let Some(mut editor) = self.of(window).and_then(|id| self.editor(id)) else {
            return asked;
        };
        if editor.can_resize() {
            editor.adjust_size(asked).unwrap_or(asked)
        } else {
            editor.size().unwrap_or(asked)
        }
    }
}
