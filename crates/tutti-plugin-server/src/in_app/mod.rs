//! The server inside the app: a front on the app's own main thread and run loop, for Audio Units,
//! whose editors can go into the app's views only from the process that holds those.

#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "macOS alone has the front; the rest is built to be linted"
    )
)]
mod connection;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::set_in_app_open_limit;
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "macOS alone has the front; the rest is built to be tried"
    )
)]
mod turns;

use std::fmt;
use std::marker::PhantomData;

use tutti_plugin_client::InAppConnector;
use tutti_plugin_host::MainThreadMarker;
use tutti_plugin_types::Error;

/// Runs Audio Units on your app's main thread, each rendering in a process of Apple's, so that
/// their windows can be made inside your own. Reached as a server you spawn is:
/// [`Server::connect`] with its [`connector`](InAppServer::connector) gives a `Server`, whose
/// plugins, processors and reports are those of any other. Make it once and keep it as long as the
/// app runs.
///
/// # What it asks of your app
///
/// - **Your main run loop must run**, as it does under `NSApplication`. The server's work is done
///   from it, so while it does not turn nothing is answered.
/// - **No wait blocks that thread** while the server is there: [`Reply::wait`] and its timed forms
///   fail at once with [`ErrorKind::WrongThread`] for every plugin, in the app's process or not.
///   Await the reply or look with `try_wait`, or wait on another thread. Blocking on a future there
///   cannot be found out, and hangs for good.
/// - **To save as the app quits**, answer `applicationShouldTerminate:` with `NSTerminateLater`,
///   and reply once the saves are answered. `terminate:` alone ends the process with nothing saved.
///
/// # While your app is inside a callback
///
/// While the app runs the loop from inside one of its own callbacks, as a modal alert run from a
/// timer does, a plugin's call may be on the stack. Activate, deactivate, close and what is asked
/// of a plugin behind one of them then wait until the callback returns, with no limit on how long.
///
/// # What a plugin can do to your app
///
/// - A unit that hangs in a call (a load, a save, a restore) freezes your app, and no limit helps.
/// - A unit that hangs in a block makes late blocks and no more. Its connection ends at the block's
///   limit, and the unit, its thread and its process are leaked for good, as is one whose audio
///   thread panicked: [`leaked_units`](InAppServer::leaked_units) counts them.
/// - The server's threads live in your app: they run its panic hook and use its allocator.
///
/// # Dropping
///
/// Dropping it ends every connection, which each client is told as the end of a server. It waits
/// for nothing: the plugins are closed over the run loop's next turns.
///
/// # Platform-specific behavior
///
/// macOS alone; elsewhere [`new`](InAppServer::new) fails. It loads Audio Units, always in a
/// separate process, and has no ARA: a server you spawn has it.
///
/// A unit's editor goes into a window of its own, with the client's
/// [`Editor::open_window`](tutti_plugin_client::Editor::open_window), or inside a view of yours,
/// with [`Editor::open_in`](tutti_plugin_client::Editor::open_in), on your main thread. The window
/// is a panel of your app's: see
/// [`Editor`](tutti_plugin_client::Editor#in-its-own-window). Make your `NSApplication` first. The
/// unit draws its editor from its own process; your process has a view of the system's that shows
/// it. What that asks of a view of yours is in
/// [`Editor`](tutti_plugin_client::Editor#inside-your-view-on-macos).
///
/// # Examples
///
/// ```no_run
/// use tutti_plugin_client::{Host, Server, Timeouts};
/// use tutti_plugin_server::{InAppServer, MainThreadMarker};
///
/// # fn example(unit: tutti_plugin_client::PluginSource) -> Result<(), Box<dyn std::error::Error>> {
/// let main = MainThreadMarker::new().ok_or("not the main thread")?;
/// let server = InAppServer::new(main)?;
/// // Answered while the app's run loop turns: look at it from there, or await it.
/// let loading = tutti_plugin_client::load_in_app(
///     &server.connector(),
///     unit,
///     &Host::new("my app", "1.0"),
///     Timeouts::new(),
/// );
/// # Ok(())
/// # }
/// ```
///
/// [`Server::connect`]: tutti_plugin_client::Server::connect
/// [`Reply::wait`]: tutti_plugin_types::Reply::wait
/// [`ErrorKind::WrongThread`]: tutti_plugin_types::ErrorKind::WrongThread
pub struct InAppServer {
    #[cfg(target_os = "macos")]
    guard: mac::Guard,
    #[cfg(not(target_os = "macos"))]
    never: std::convert::Infallible,
    /// It is the main thread's.
    _thread: PhantomData<*const ()>,
}

impl InAppServer {
    /// Starts the server, on the thread `main` says is the main one.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Unsupported`]: the system is not macOS.
    /// - [`ErrorKind::Busy`]: there is one already, or the last one dropped is still ending, which
    ///   it does while the run loop turns.
    /// - [`ErrorKind::Io`]: the system gave no place on the run loop.
    ///
    /// [`ErrorKind::Unsupported`]: tutti_plugin_types::ErrorKind::Unsupported
    /// [`ErrorKind::Busy`]: tutti_plugin_types::ErrorKind::Busy
    /// [`ErrorKind::Io`]: tutti_plugin_types::ErrorKind::Io
    #[cfg(target_os = "macos")]
    pub fn new(main: MainThreadMarker) -> Result<InAppServer, Error> {
        Ok(InAppServer {
            guard: mac::Guard::new(main)?,
            _thread: PhantomData,
        })
    }

    /// Fails: the in-app server is for macOS.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Unsupported`](tutti_plugin_types::ErrorKind::Unsupported), always.
    #[cfg(not(target_os = "macos"))]
    pub fn new(main: MainThreadMarker) -> Result<InAppServer, Error> {
        let _ = main;
        Err(Error::new(
            tutti_plugin_types::ErrorKind::Unsupported,
            "in-app server: it is for macOS",
        ))
    }

    /// Returns the way to this server, for any thread.
    #[must_use]
    pub fn connector(&self) -> InAppConnector {
        #[cfg(target_os = "macos")]
        return self.guard.connector();
        #[cfg(not(target_os = "macos"))]
        match self.never {}
    }

    /// Returns how many units are leaked for good, of the connections that have ended: those whose
    /// audio thread panicked, or has been in one block for five seconds. A hung one whose block
    /// returns after all is freed and no longer counted. As of the run loop's last turn.
    #[must_use]
    pub fn leaked_units(&self) -> usize {
        #[cfg(target_os = "macos")]
        return self.guard.leaked();
        #[cfg(not(target_os = "macos"))]
        match self.never {}
    }
}

impl fmt::Debug for InAppServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InAppServer").finish_non_exhaustive()
    }
}
