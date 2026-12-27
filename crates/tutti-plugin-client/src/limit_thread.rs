//! The one thread that enforces the limits of every server. It never writes to a server, so one
//! that stopped reading cannot keep it from its limits.

use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread;

use crate::connection::Shared;

struct LimitedServers {
    servers: Vec<Weak<Shared>>,
    /// Set when the limits are to be checked again.
    is_recheck_requested: bool,
}

static LIMITED_SERVERS: Mutex<LimitedServers> = Mutex::new(LimitedServers {
    servers: Vec::new(),
    is_recheck_requested: false,
});
static RECHECK_REQUESTED: Condvar = Condvar::new();

fn limited_servers() -> MutexGuard<'static, LimitedServers> {
    LIMITED_SERVERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Has the limits of `server` enforced, starting the thread if it is the first.
pub(crate) fn enforce_limits_of(server: &Arc<Shared>) -> io::Result<()> {
    static LIMIT_THREAD_STARTED: OnceLock<()> = OnceLock::new();
    {
        let mut limited = limited_servers();
        // Under the lock, so that two first servers start one thread.
        if LIMIT_THREAD_STARTED.get().is_none() {
            thread::Builder::new()
                .name("tp-server-limits".to_owned())
                .spawn(run_limit_thread)?;
            let _ = LIMIT_THREAD_STARTED.set(());
        }
        limited.servers.push(Arc::downgrade(server));
    }
    recheck_limits();
    Ok(())
}

/// Has the limits of every server checked again, as they changed.
pub(crate) fn recheck_limits() {
    limited_servers().is_recheck_requested = true;
    RECHECK_REQUESTED.notify_one();
}

fn run_limit_thread() {
    loop {
        let live_servers: Vec<_> = {
            let mut limited = limited_servers();
            limited.is_recheck_requested = false;
            limited.servers.retain(|server| server.strong_count() > 0);
            limited.servers.iter().filter_map(Weak::upgrade).collect()
        };
        let check_interval = live_servers
            .iter()
            .filter_map(|server| server.enforce_limits())
            .min();
        drop(live_servers);
        let limited_guard = limited_servers();
        match check_interval {
            Some(check_interval) => drop(
                RECHECK_REQUESTED
                    .wait_timeout_while(limited_guard, check_interval, |limited| {
                        !limited.is_recheck_requested
                    })
                    .unwrap_or_else(PoisonError::into_inner),
            ),
            None => drop(
                RECHECK_REQUESTED
                    .wait_while(limited_guard, |limited| !limited.is_recheck_requested)
                    .unwrap_or_else(PoisonError::into_inner),
            ),
        }
    }
}
