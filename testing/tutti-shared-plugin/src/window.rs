//! A window that is none: a parent an app can give a host, whose handle names no window of the OS. The test plugin
//! never dereferences a handle, it records it.

use std::fmt;

use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, WindowHandle};

/// A made-up window of this platform's kind (Win32, AppKit or Xlib), which runs a closure when it is dropped.
pub struct Window {
    handle: u32,
    on_drop: Option<Box<dyn FnOnce()>>,
}

impl Window {
    /// The window whose handle is `handle`, which is not zero; `on_drop` runs when it is dropped.
    pub fn new(handle: u32, on_drop: impl FnOnce() + 'static) -> Window {
        Window {
            handle,
            on_drop: Some(Box::new(on_drop)),
        }
    }

    fn raw(&self) -> Option<RawWindowHandle> {
        #[cfg(windows)]
        {
            let hwnd = std::num::NonZeroIsize::new(isize::try_from(self.handle).ok()?)?;
            Some(RawWindowHandle::Win32(
                raw_window_handle::Win32WindowHandle::new(hwnd),
            ))
        }
        #[cfg(target_os = "macos")]
        {
            let view = std::ptr::NonNull::new(std::ptr::without_provenance_mut(
                usize::try_from(self.handle).ok()?,
            ))?;
            Some(RawWindowHandle::AppKit(
                raw_window_handle::AppKitWindowHandle::new(view),
            ))
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            (self.handle != 0).then(|| {
                RawWindowHandle::Xlib(raw_window_handle::XlibWindowHandle::new(self.handle.into()))
            })
        }
    }
}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = self.raw().ok_or(HandleError::Unavailable)?;
        // SAFETY: the handle is a made-up number nothing dereferences: the test plugin, the only plugin given it,
        // records it.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl fmt::Debug for Window {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Window")
            .field("handle", &self.handle)
            .finish_non_exhaustive()
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Some(on_drop) = self.on_drop.take() {
            on_drop();
        }
    }
}
