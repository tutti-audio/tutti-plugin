//! The fake editor both shells share: its size, the parent windows the library's editors hold and the codes the
//! transcript names a window system by.

use std::sync::{Mutex, PoisonError};

/// The size an editor starts with.
pub(crate) const SIZE: (u32, u32) = (400, 300);
/// The size a [`trigger::EDITOR_RESIZE`](super::trigger::EDITOR_RESIZE) asks for.
pub(crate) const ASKED: (u32, u32) = (640, 480);
/// The step each side of a size is brought down to when it is adjusted.
const STEP: u32 = 10;

/// The codes of a window system, as the transcript's editor records name it.
pub(crate) mod system {
    pub(crate) const WIN32: u32 = 1;
    pub(crate) const COCOA: u32 = 2;
    pub(crate) const X11: u32 = 3;
    /// The one of this platform.
    pub(crate) const NATIVE: u32 = if cfg!(windows) {
        WIN32
    } else if cfg!(target_os = "macos") {
        COCOA
    } else {
        X11
    };
}

/// The parent windows the editors of the library hold, so that one object can say what another still holds.
static PARENTS: Mutex<Vec<u64>> = Mutex::new(Vec::new());

pub(crate) fn parents() -> Vec<u64> {
    PARENTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub(crate) fn take_parent(parent: u64) {
    PARENTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(parent);
}

pub(crate) fn leave_parent(parent: u64) {
    let mut parents = PARENTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(at) = parents.iter().position(|p| *p == parent) {
        parents.remove(at);
    }
}

/// The largest size of the editor's steps inside `width` by `height`, never smaller than one step.
pub(crate) fn adjusted(width: u32, height: u32) -> (u32, u32) {
    let down = |side: u32| (side / STEP).max(1) * STEP;
    (down(width), down(height))
}
