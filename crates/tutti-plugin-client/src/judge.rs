//! The one thread that judges the limits of every server. It never writes to a server, so one that
//! stopped reading cannot keep it from its limits.

use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread;

use crate::connection::Shared;

struct Servers {
    all: Vec<Weak<Shared>>,
    /// Set when there is something new to look at.
    changed: bool,
}

static SERVERS: Mutex<Servers> = Mutex::new(Servers {
    all: Vec::new(),
    changed: false,
});
static CHANGED: Condvar = Condvar::new();

fn servers() -> MutexGuard<'static, Servers> {
    SERVERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Has the limits of `server` judged, starting the thread if it is the first.
pub(crate) fn add(server: &Arc<Shared>) -> io::Result<()> {
    static STARTED: OnceLock<()> = OnceLock::new();
    {
        let mut servers = servers();
        // Under the lock, so that two first servers start one thread.
        if STARTED.get().is_none() {
            thread::Builder::new()
                .name("tp-server-judge".to_owned())
                .spawn(run)?;
            let _ = STARTED.set(());
        }
        servers.all.push(Arc::downgrade(server));
    }
    nudge();
    Ok(())
}

/// Has every server looked at again, as limits changed.
pub(crate) fn nudge() {
    servers().changed = true;
    CHANGED.notify_one();
}

fn run() {
    loop {
        let live: Vec<_> = {
            let mut servers = servers();
            servers.changed = false;
            servers.all.retain(|server| server.strong_count() > 0);
            servers.all.iter().filter_map(Weak::upgrade).collect()
        };
        let tick = live.iter().filter_map(|server| server.judge()).min();
        drop(live);
        let waiting = servers();
        match tick {
            Some(tick) => drop(
                CHANGED
                    .wait_timeout_while(waiting, tick, |servers| !servers.changed)
                    .unwrap_or_else(PoisonError::into_inner),
            ),
            None => drop(
                CHANGED
                    .wait_while(waiting, |servers| !servers.changed)
                    .unwrap_or_else(PoisonError::into_inner),
            ),
        }
    }
}
