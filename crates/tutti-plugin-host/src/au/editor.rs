//! An Audio Unit's view as the plugin's editor.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use std::task::Poll;

use raw_window_handle::HasWindowHandle;
use tutti_au::{State, View, ViewSize};
use tutti_plugin_types::{EditorSize, Error, ErrorKind};
use web_time::Instant;

use crate::au::{AuPlugin, error_map};
use crate::editor::{
    BeforeAttach, EditorBinding, OpenProgress, editor_not_open_error, plugin_size,
};

/// The steps of one open, for a server that gives up on it: the unit may never answer.
#[derive(Debug)]
pub(crate) struct OpenTrace {
    asked: Instant,
    /// How often the unit has been asked for its view.
    request_count: u32,
    /// When the request is to be looked at although nothing wakes it.
    look_again: Option<Instant>,
    look_count: u32,
    last_look: Option<Instant>,
    answer: Option<(Instant, &'static str)>,
}

impl OpenTrace {
    fn new() -> OpenTrace {
        OpenTrace {
            asked: Instant::now(),
            request_count: 1,
            look_again: None,
            look_count: 0,
            last_look: None,
            answer: None,
        }
    }

    fn describe(&self) -> String {
        let answer = match self.answer {
            Some((at, what)) => format!("answered {what} after {:?}", at - self.asked),
            None => "not answered".to_owned(),
        };
        format!(
            "view asked {:?} ago, {} times in all, {answer}; looked {} times, last {:?} ago",
            self.asked.elapsed(),
            self.request_count,
            self.look_count,
            self.last_look.map(|at| at.elapsed()),
        )
    }
}

/// Where the view is. An open that the unit has not answered yet shares it.
#[derive(Clone, Default)]
pub(crate) struct AuEditorSlot(Rc<RefCell<EditorState>>);

#[derive(Default)]
enum EditorState {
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

impl fmt::Debug for AuEditorSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorSlot").finish_non_exhaustive()
    }
}

impl AuEditorSlot {
    fn with_view<R>(&self, call: &str, body: impl FnOnce(&mut View) -> R) -> Result<R, Error> {
        match &mut *self.0.borrow_mut() {
            EditorState::Open(open) => Ok(body(&mut open.view)),
            _ => Err(editor_not_open_error(call)),
        }
    }

    /// Ends the editor, open or on its way.
    pub(crate) fn close(&self) {
        // Taken out first: a view may call back while it goes.
        let slot = std::mem::take(&mut *self.0.borrow_mut());
        drop(slot);
    }

    /// The size of the open view, once it has one.
    pub(crate) fn size(&self) -> Option<EditorSize> {
        self.with_view("size", |view| {
            let size = view.size();
            has_size(size).then(|| editor_size("size", size).ok())?
        })
        .ok()
        .flatten()
    }
}

/// One open on its way. Dropped before the unit answers, it leaves the editor closed.
struct Opening {
    slot: AuEditorSlot,
    token: Rc<()>,
}

impl Opening {
    fn begin_open(slot: &AuEditorSlot) -> Opening {
        let token = Rc::new(());
        *slot.0.borrow_mut() = EditorState::Opening(Rc::clone(&token));
        Opening {
            slot: slot.clone(),
            token,
        }
    }

    /// Whether the slot still waits for this open: it was not closed.
    fn is_current(&self) -> bool {
        matches!(&*self.slot.0.borrow(), EditorState::Opening(token) if Rc::ptr_eq(token, &self.token))
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        if self.is_current() {
            *self.slot.0.borrow_mut() = EditorState::Closed;
        }
    }
}

fn closed_while_opening_error() -> Error {
    Error::new(
        ErrorKind::Gone,
        "open: the editor was closed before it was there",
    )
}

/// The size taken for a view that has none yet: a unit in a process of its own may give one only
/// once its view is shown, which is then told as any change of its size is.
const UNSIZED: EditorSize = EditorSize {
    width: 600,
    height: 400,
};

/// Whether the view has a size.
fn has_size(size: ViewSize) -> bool {
    size.width > 0.0 && size.height > 0.0
}

/// Whether a view of `size` is to be set to `asked`. One with no size yet is left as it is: the
/// size it was said to have is [`UNSIZED`], and setting that would override the unit's own, which
/// is yet to come.
fn takes_size(size: ViewSize, can_resize: bool, asked: EditorSize) -> Result<bool, Error> {
    if !has_size(size) {
        return Ok(false);
    }
    // A fixed view that asked for a size is given it.
    if !can_resize && editor_size("set_size", size)? != asked {
        return Err(Error::new(
            ErrorKind::Refused,
            "set_size: the editor has a fixed size",
        ));
    }
    Ok(true)
}

/// A size in points, brought up to whole ones; [`UNSIZED`] for a view with none.
fn editor_size(call: &str, size: ViewSize) -> Result<EditorSize, Error> {
    if !has_size(size) {
        return Ok(UNSIZED);
    }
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
fn attach_view(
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
    // The unit may only have stated the size it wants. One that has stated none is left to.
    if has_size(view.size()) {
        view.set_size(view_size(size));
    }
    let open = OpenView {
        view,
        _parent: parent,
    };
    Ok((open, size))
}

impl<S: State> EditorBinding for AuPlugin<S> {
    fn has_editor(&mut self) -> bool {
        self.unit.provides_user_interface()
    }

    fn is_open(&mut self) -> bool {
        !matches!(&*self.about.editor.0.borrow(), EditorState::Closed)
    }

    fn open(
        &mut self,
        parent: Box<dyn HasWindowHandle>,
        _: f64,
        sized: Option<BeforeAttach>,
    ) -> Result<OpenProgress, Error> {
        if self.is_open() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "open: the editor is open already",
            ));
        }
        let opening = Opening::begin_open(&self.about.editor);
        let trace = Rc::clone(&self.about.open_trace);
        let mut request = self.unit.request_view();
        *trace.borrow_mut() = Some(OpenTrace {
            look_again: request.look_again_at(),
            ..OpenTrace::new()
        });
        let mut window = Some((parent, sized));
        let completion = self.about.waker.clone();
        Ok(OpenProgress::Opening(crate::reply::on_main_thread(
            move |cx| {
                if !opening.is_current() {
                    return Poll::Ready(Err(closed_while_opening_error()));
                }
                completion.register(cx.waker());
                let answer = request.try_take();
                if let Some(trace) = trace.borrow_mut().as_mut() {
                    trace.request_count = request.request_count();
                    trace.look_again = request.look_again_at();
                    trace.look_count += 1;
                    trace.last_look = Some(Instant::now());
                    if let Some(answer) = &answer {
                        let what = match answer {
                            Ok(_) => "with a view",
                            Err(_) => "with an error",
                        };
                        trace.answer = Some((Instant::now(), what));
                    }
                }
                let Some(answer) = answer else {
                    return Poll::Pending;
                };
                let Some((parent, sized)) = window.take() else {
                    return Poll::Ready(Err(closed_while_opening_error()));
                };
                let attached = answer
                    .map_err(|e| error_map::au("open: the editor was not made", e))
                    .and_then(|view| attach_view(view, parent, sized));
                Poll::Ready(attached.and_then(|(open, size)| {
                    // The app or the view may have closed it from inside.
                    if !opening.is_current() {
                        return Err(closed_while_opening_error());
                    }
                    *opening.slot.0.borrow_mut() = EditorState::Open(open);
                    Ok(size)
                }))
            },
        )))
    }

    fn open_trace(&mut self) -> Option<String> {
        let trace = self.about.open_trace.borrow();
        trace.as_ref().map(OpenTrace::describe)
    }

    fn look_again_at(&mut self) -> Option<Instant> {
        let trace = self.about.open_trace.borrow();
        trace
            .as_ref()
            .filter(|trace| trace.answer.is_none())
            .and_then(|trace| trace.look_again)
    }

    fn request_count(&mut self) -> u32 {
        let trace = self.about.open_trace.borrow();
        trace.as_ref().map_or(0, |trace| trace.request_count)
    }

    fn size(&mut self) -> Result<EditorSize, Error> {
        self.about
            .editor
            .with_view("size", |view| editor_size("size", view.size()))?
    }

    fn set_size(&mut self, size: EditorSize) -> Result<(), Error> {
        self.about.editor.with_view("set_size", |view| {
            if takes_size(view.size(), view.can_resize(), size)? {
                view.set_size(view_size(size));
            }
            Ok(())
        })?
    }

    fn can_resize(&mut self) -> bool {
        self.about
            .editor
            .with_view("can_resize", |view| view.can_resize())
            .unwrap_or(false)
    }

    /// A view that resizes takes any size.
    fn adjust_size(&mut self, size: EditorSize) -> Result<EditorSize, Error> {
        self.about.editor.with_view("adjust_size", |view| {
            if view.can_resize() {
                Ok(size)
            } else {
                editor_size("adjust_size", view.size())
            }
        })?
    }

    /// The system scales the view with its window.
    fn set_scale(&mut self, _: f64) -> Result<(), Error> {
        self.about.editor.with_view("set_scale", |_| ())
    }

    fn close(&mut self) {
        self.about.editor.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_closed(slot: &AuEditorSlot) -> bool {
        matches!(&*slot.0.borrow(), EditorState::Closed)
    }

    /// A window is never given a size of nothing.
    #[test]
    fn a_view_with_no_size_yet_is_taken_to_be_600_by_400() {
        for (width, height) in [(0.0, 0.0), (300.0, 0.0), (0.0, 200.0)] {
            let size = editor_size("size", ViewSize { width, height });
            assert_eq!(
                size.ok(),
                Some(EditorSize::new(600, 400)),
                "{width}x{height}"
            );
        }
        let size = editor_size(
            "size",
            ViewSize {
                width: 299.5,
                height: 1.0,
            },
        );
        assert_eq!(size.ok(), Some(EditorSize::new(300, 1)));
    }

    #[test]
    fn a_view_with_no_size_yet_is_given_none() {
        let nothing = ViewSize {
            width: 0.0,
            height: 0.0,
        };
        let some = ViewSize {
            width: 300.0,
            height: 200.0,
        };
        for can_resize in [false, true] {
            let taken = takes_size(nothing, can_resize, UNSIZED);
            assert_eq!(taken.ok(), Some(false));
        }
        assert_eq!(
            takes_size(some, false, EditorSize::new(300, 200)).ok(),
            Some(true)
        );
        assert!(takes_size(some, false, UNSIZED).is_err());
        assert_eq!(takes_size(some, true, UNSIZED).ok(), Some(true));
    }

    #[test]
    fn an_open_dropped_on_its_way_leaves_the_editor_closed() {
        let slot = AuEditorSlot::default();
        let opening = Opening::begin_open(&slot);
        assert!(opening.is_current());
        assert!(!is_closed(&slot));
        drop(opening);
        assert!(is_closed(&slot));
    }

    #[test]
    fn a_close_ends_an_open_and_not_the_next_one() {
        let slot = AuEditorSlot::default();
        let first = Opening::begin_open(&slot);
        slot.close();
        assert!(!first.is_current());
        let second = Opening::begin_open(&slot);
        assert!(!first.is_current());
        drop(first);
        assert!(second.is_current());
    }
}
