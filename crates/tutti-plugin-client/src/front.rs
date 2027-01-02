//! The way to a server that runs in the app's own process, and what this crate and such a
//! server's front share. The front is `tutti-plugin-server`'s.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use raw_window_handle::WindowHandle;
use tutti_ipc_channel::ChildEnd;
use tutti_plugin_types::{Error, ErrorKind};

/// The way to a server that runs on your app's main thread, for
/// [`Server::connect`](crate::Server::connect) and [`load_in_app`](crate::load_in_app). It goes to
/// any thread, and a clone leads to the same server. `tutti-plugin-server`'s `InAppServer` makes it.
#[derive(Clone)]
pub struct InAppConnector {
    front: Arc<dyn Front>,
}

impl InAppConnector {
    /// A connector to `front`.
    #[doc(hidden)]
    #[must_use]
    pub fn new(front: Arc<dyn Front>) -> InAppConnector {
        InAppConnector { front }
    }

    /// The front it leads to, for a server's own side of the seam.
    #[doc(hidden)]
    #[must_use]
    pub fn front(&self) -> &dyn Front {
        &*self.front
    }
}

impl fmt::Debug for InAppConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InAppConnector").finish_non_exhaustive()
    }
}

/// A server in the app's process, as a client reaches it.
#[doc(hidden)]
pub trait Front: Send + Sync {
    /// Takes a connection to serve. Called on any thread; it waits for nothing.
    ///
    /// # Errors
    ///
    /// The server takes no connection: the client's reply fails with this.
    fn accept(&self, offer: Offer) -> Result<(), Error>;

    /// Keeps the view of `window` for the connection that has `progress`, and returns the number
    /// that an open of an editor inside it names it by. The number is for one open, of that
    /// connection alone. The view is let go of when it is used or the connection ends.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Unsupported`]: the server puts no editor into a view.
    /// - [`ErrorKind::InvalidInput`]: the view is in no window, or the handle is no AppKit view.
    /// - [`ErrorKind::WrongThread`]: this is not the main thread.
    /// - [`ErrorKind::Gone`]: the server or the connection has ended.
    fn keep_view(&self, window: WindowHandle<'_>, progress: &Progress) -> Result<u64, Error> {
        let _ = (window, progress);
        Err(Error::new(
            ErrorKind::Unsupported,
            "open: this server puts no editor into a view of your app",
        ))
    }
}

/// A connection offered to a [`Front`].
#[doc(hidden)]
#[derive(Debug)]
pub struct Offer {
    /// The server's end of the channel, to [`open`](ChildEnd::open).
    pub end: ChildEnd,
    /// Where the server says what it has taken.
    pub progress: Progress,
}

/// How far a server in the app's process has got with a connection, which starts the limits of
/// what it has taken. The server stores before it runs what it took.
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
pub struct Progress(Arc<AtomicU64>);

impl Progress {
    /// Whether this is the record of the same connection as `other`.
    #[must_use]
    pub fn is_same(&self, other: &Progress) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The connection is being served: the first message is due.
    pub fn take_connection(&self) {
        self.0.fetch_max(1, Ordering::Release);
    }

    /// The call numbered `number`, and every one before it, has been taken.
    pub fn record_taken(&self, number: u64) {
        self.0
            .fetch_max(number.saturating_add(1), Ordering::Release);
    }

    pub(crate) fn has_taken_connection(&self) -> bool {
        self.0.load(Ordering::Acquire) >= 1
    }

    pub(crate) fn has_taken(&self, number: u64) -> bool {
        self.0.load(Ordering::Acquire) > number
    }
}
