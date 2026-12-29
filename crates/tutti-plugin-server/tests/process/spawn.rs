//! A server that does not start, or does not speak what the client does, is refused by name.

use std::time::{Duration, Instant};

use tutti_plugin_client::{ErrorKind, Server, Timeouts, TryWaitError};
use tutti_plugin_wire::PROTOCOL;

use crate::fault::example;
use crate::support::*;

/// The fake server run under `name`, which says what it does.
fn spawn(plugin_files: &PluginFiles, name: &str, limit: Duration) -> (ErrorKind, String) {
    let path = plugin_files.path(&format!("{name}{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(example("plugin-server-fake"), &path).unwrap();
    let error = Server::spawn(path, Timeouts::new().with_spawn(limit))
        .wait()
        .expect_err("not a server");
    (error.kind(), error.reason().to_owned())
}

#[test]
fn a_server_of_another_version_or_protocol_is_refused() {
    let plugin_files = PluginFiles::new();
    let version = env!("CARGO_PKG_VERSION");
    let (kind, reason) = spawn(&plugin_files, "fake-other-version", LIMIT);
    assert_eq!(kind, ErrorKind::Incompatible, "{reason}");
    assert!(reason.contains(&format!("{version}-other")), "{reason}");
    let (kind, reason) = spawn(&plugin_files, "fake-other-protocol", LIMIT);
    assert_eq!(kind, ErrorKind::Incompatible, "{reason}");
    let theirs = format!("speaks protocol {} ", PROTOCOL + 1);
    let ours = format!("this client protocol {PROTOCOL} ");
    assert!(reason.contains(&theirs), "{reason}");
    assert!(reason.contains(&ours), "{reason}");
}

#[test]
fn a_server_that_says_nothing_or_ends_is_refused() {
    let plugin_files = PluginFiles::new();
    let (kind, reason) = spawn(&plugin_files, "fake-silent", Duration::from_millis(200));
    assert_eq!(kind, ErrorKind::TimedOut, "{reason}");
    let (kind, reason) = spawn(&plugin_files, "fake-exits", LIMIT);
    assert_eq!(kind, ErrorKind::Gone, "{reason}");
    assert!(reason.contains('7'), "the exit status: {reason}");
    let missing = Server::spawn(
        plugin_files.path("nothing"),
        Timeouts::new().with_spawn(LIMIT),
    )
    .wait()
    .expect_err("no file");
    assert_eq!(missing.kind(), ErrorKind::NotFound, "{missing}");
}

/// A program that never speaks is not waited for for ever: unless the app says otherwise, a start
/// has 30 seconds.
#[test]
fn a_start_has_a_limit_unless_the_app_says_otherwise() {
    let limited = Timeouts::new().with_spawn(Duration::from_secs(30));
    assert_eq!(Timeouts::new(), limited);
    assert_eq!(Timeouts::default(), limited);
    assert_ne!(Timeouts::new().without_spawn(), limited);
}

/// Whether a running process holds the lock at `path`.
fn is_locked(path: &std::path::Path) -> bool {
    std::fs::File::open(path).is_ok_and(|lock| lock.try_lock().is_err())
}

fn until(what: &str, ready: impl Fn() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < LIMIT, "waited for {what} for ever");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_server_is_started_without_waiting_and_ends_with_a_reply_dropped_unread() {
    let plugin_files = PluginFiles::new();
    let path = plugin_files.path(&format!("fake-silent{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(example("plugin-server-fake"), &path).unwrap();
    let lock = path.with_extension("lock");
    // Without the limit on a start, so that only the drop can end the server.
    let mut reply = Server::spawn(&path, Timeouts::new().without_spawn());
    assert!(matches!(reply.try_wait(), Err(TryWaitError::Pending)));
    until("the server", || is_locked(&lock));
    drop(reply);
    until("the server's end", || !is_locked(&lock));
}
