//! The contract's own calls of the OS, and all of its `unsafe`: a window handle of any number, and on Windows the app's
//! window the editor cases put an editor inside.

use tutti_plugin_client::raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
};

#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub(crate) use windows::{AppWindow, Awareness, post_key, same_awareness};

/// A window handle of any system, as an app would give one.
pub(crate) struct Raw(pub(crate) RawWindowHandle);

impl HasWindowHandle for Raw {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: the client reads the number and makes no call with it; what the server does with a number that names
        // no window is what a case is about.
        Ok(unsafe { WindowHandle::borrow_raw(self.0) })
    }
}
