//! The editor's window, for a caller that sizes it to the editor as it opens, and that takes notices while a plugin's own
//! menu or dialog runs.
//!
//! [`Editor::open_in`] is for an app that has its window already.

use raw_window_handle::HasWindowHandle;
use tutti_plugin_types::{EditorSize, Error};

use crate::Editor;
pub use crate::editor::keeping_editors;

/// [`Editor::open_in`] in a window that is made to the editor's size: `sized` is told it, and whether the user may resize
/// the window, before the editor is put in it.
///
/// # Errors
///
/// As [`Editor::open_in`].
pub fn open_sized(
    editor: &mut Editor<'_>,
    parent: impl HasWindowHandle + 'static,
    scale: f64,
    resize: impl FnMut(EditorSize) -> bool + 'static,
    sized: impl FnMut(EditorSize, bool),
) -> Result<(), Error> {
    editor.open_sized(parent, scale, resize, sized)
}
