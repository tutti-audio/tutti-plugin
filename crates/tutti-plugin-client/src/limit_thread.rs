//! The one thread that enforces the limits of every server. It never writes to a server, so one
//! that stopped reading cannot keep it from its limits.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread::{self, Thread};

use crate::connection::Shared;

static LIMITED_SERVERS: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());
/// The thread, once it runs. It parks between checks, and whoever has something new for it
/// unparks it, which waits for nothing and is not lost when it comes before the park.
static LIMIT_THREAD: OnceLock<Thread> = OnceLock::new();

fn limited_servers() -> MutexGuard<'static, Vec<Weak<Shared>>> {
    LIMITED_SERVERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Has the limits of `server` enforced, starting the thread if it is the first.
pub(crate) fn enforce_limits_of(server: &Arc<Shared>) -> io::Result<()> {
    {
        let mut limited = limited_servers();
        // Under the lock, so that two first servers start one thread.
        if LIMIT_THREAD.get().is_none() {
            let started = thread::Builder::new()
                .name("tp-server-limits".to_owned())
                .spawn(run_limit_thread)?;
            let _ = LIMIT_THREAD.set(started.thread().clone());
        }
        limited.push(Arc::downgrade(server));
    }
    recheck_limits();
    Ok(())
}

/// Has every server looked at again, as its limits changed or it was killed. It never waits,
/// allocates or frees, so an audio thread may call it.
pub(crate) fn recheck_limits() {
    if let Some(limit_thread) = LIMIT_THREAD.get() {
        limit_thread.unpark();
    }
}

fn run_limit_thread() {
    loop {
        let live_servers: Vec<_> = {
            let mut limited = limited_servers();
            limited.retain(|server| server.strong_count() > 0);
            limited.iter().filter_map(Weak::upgrade).collect()
        };
        let check_interval = live_servers
            .iter()
            .filter_map(|server| server.enforce_limits())
            .min();
        drop(live_servers);
        match check_interval {
            Some(check_interval) => thread::park_timeout(check_interval),
            None => thread::park(),
        }
    }
}
