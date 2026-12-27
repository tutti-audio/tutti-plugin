//! An Audio Unit's view as the plugin's editor.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use std::task::Poll;

use raw_window_handle::HasWindowHandle;
use tutti_au::{State, View, ViewSize};
use tutti_plugin_types::{EditorSize, Error, ErrorKind};

use crate::au::{AuPlugin, error_map};
use crate::editor::{BeforeAttach, EditorBinding, Opened, not_open, plugin_size};

/// Where the view is. An open that the unit has not answered yet shares it.
#[derive(Clone, Default)]
pub(crate) struct EditorSlot(Rc<RefCell<Slot>>);

#[derive(Default)]
enum Slot {
    #[default]
    Closed,
    /// The unit makes the view for the open that has this token.
    Opening(Rc<()>),
    Open(OpenView),
}

/// A view in the app's window, and the window: dropped in this order.
struct OpenView {
    view: View,
    _parent: Box<dyn HasWindowHandle>,
}

impl fmt::Debug for EditorSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorSlot").finish_non_exhaustive()
    }
}

impl EditorSlot {
    fn with<R>(&self, call: &str, body: impl FnOnce(&mut View) -> R) -> Result<R, Error> {
        match &mut *self.0.borrow_mut() {
            Slot::Open(open) => Ok(body(&mut open.view)),
            _ => Err(not_open(call)),
        }
    }

    /// Ends the editor, open or on its way.
    pub(crate) fn close(&self) {
        // Taken out first: a view may call back while it goes.
        let slot = std::mem::take(&mut *self.0.borrow_mut());
        drop(slot);
    }

    /// The size of the open view.
    pub(crate) fn size(&self) -> Option<EditorSize> {
        self.with("size", |view| editor_size("size", view.size()))
            .and_then(|size| size)
            .ok()
    }
}

/// One open on its way. Dropped before the unit answers, it leaves the editor closed.
struct Opening {
    slot: EditorSlot,
    token: Rc<()>,
}

impl Opening {
    fn begin(slot: &EditorSlot) -> Opening {
        let token = Rc::new(());
        *slot.0.borrow_mut() = Slot::Opening(Rc::clone(&token));
        Opening {
            slot: slot.clone(),
            token,
        }
    }

    /// Whether the slot still waits for this open: it was not closed.
    fn is_current(&self) -> bool {
        matches!(&*self.slot.0.borrow(), Slot::Opening(token) if Rc::ptr_eq(token, &self.token))
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        if self.is_current() {
            *self.slot.0.borrow_mut() = Slot::Closed;
        }
    }
}

fn closed_on_its_way() -> Error {
    Error::new(
        ErrorKind::Gone,
        "open: the editor was closed before it was there",
    )
}

/// A size in points, brought up to whole ones.
fn editor_size(call: &str, size: ViewSize) -> Result<EditorSize, Error> {
    // The cast brings a number outside the range to its end, which is refused.
    plugin_size(call, size.width.ceil() as i64, size.height.ceil() as i64)
}

fn view_size(size: EditorSize) -> ViewSize {
    ViewSize {
        width: f64::from(size.width),
        height: f64::from(size.height),
    }
}

/// Puts a view in the app's window.
fn attach(
    mut view: View,
    parent: Box<dyn HasWindowHandle>,
    sized: Option<BeforeAttach>,
) -> Result<(OpenView, EditorSize), Error> {
    if let Some(mut sized) = sized {
        sized(editor_size("open", view.size())?, view.can_resize());
    }
    view.set_parent(&parent)
        .map_err(|e| error_map::au("open: the editor was not put in the window", e))?;
    let size = editor_size("open", view.size())?;
    // The unit may only have stated the size it wants.
    view.set_size(view_size(size));
    let open = OpenView {
        view,
        _parent: parent,
    };
    Ok((open, size))
}

impl<S: State> EditorBinding for AuPlugin<S> {
    fn available(&mut self) -> bool {
        self.unit.provides_user_interface()
    }

    fn is_open(&mut self) -> bool {
        !matches!(&*self.about.editor.0.borrow(), Slot::Closed)
    }

    fn open(
        &mut self,
        parent: Box<dyn HasWindowHandle>,
        _: f64,
        sized: Option<BeforeAttach>,
    ) -> Result<Opened, Error> {
        if self.is_open() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "open: the editor is open already",
            ));
        }
        let opening = Opening::begin(&self.about.editor);
        let mut request = self.unit.request_view();
        let mut window = Some((parent, sized));
        let completion = self.about.waker.clone();
        Ok(Opened::Opening(crate::reply::on_main_thread(move |cx| {
            if !opening.is_current() {
                return Poll::Ready(Err(closed_on_its_way()));
            }
            completion.register(cx.waker());
            let Some(answer) = request.try_take() else {
                return Poll::Pending;
            };
            let Some((parent, sized)) = window.take() else {
                return Poll::Ready(Err(closed_on_its_way()));
            };
            let attached = answer
                .map_err(|e| error_map::au("open: the editor was not made", e))
                .and_then(|view| attach(view, parent, sized));
            Poll::Ready(attached.and_then(|(open, size)| {
                // The app or the view may have closed it from inside.
                if !opening.is_current() {
                    return Err(closed_on_its_way());
                }
                *opening.slot.0.borrow_mut() = Slot::Open(open);
                Ok(size)
            }))
        })))
    }

    fn size(&mut self) -> Result<EditorSize, Error> {
        self.about
            .editor
            .with("size", |view| editor_size("size", view.size()))?
    }

    fn set_size(&mut self, size: EditorSize) -> Result<(), Error> {
        self.about.editor.with("set_size", |view| {
            // A fixed view that asked for a size is given it.
            if !view.can_resize() && editor_size("set_size", view.size())? != size {
                return Err(Error::new(
                    ErrorKind::Refused,
                    "set_size: the editor has a fixed size",
                ));
            }
            view.set_size(view_size(size));
            Ok(())
        })?
    }

    fn can_resize(&mut self) -> bool {
        self.about
            .editor
            .with("can_resize", |view| view.can_resize())
            .unwrap_or(false)
    }

    /// A view that resizes takes any size.
    fn adjust_size(&mut self, size: EditorSize) -> Result<EditorSize, Error> {
        self.about.editor.with("adjust_size", |view| {
            if view.can_resize() {
                Ok(size)
            } else {
                editor_size("adjust_size", view.size())
            }
        })?
    }

    /// The system scales the view with its window.
    fn set_scale(&mut self, _: f64) -> Result<(), Error> {
        self.about.editor.with("set_scale", |_| ())
    }

    fn close(&mut self) {
        self.about.editor.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_closed(slot: &EditorSlot) -> bool {
        matches!(&*slot.0.borrow(), Slot::Closed)
    }

    #[test]
    fn an_open_dropped_on_its_way_leaves_the_editor_closed() {
        let slot = EditorSlot::default();
        let opening = Opening::begin(&slot);
        assert!(opening.is_current());
        assert!(!is_closed(&slot));
        drop(opening);
        assert!(is_closed(&slot));
    }

    #[test]
    fn a_close_ends_an_open_and_not_the_next_one() {
        let slot = EditorSlot::default();
        let first = Opening::begin(&slot);
        slot.close();
        assert!(!first.is_current());
        let second = Opening::begin(&slot);
        assert!(!first.is_current());
        drop(first);
        assert!(second.is_current());
    }
}
