//! A server that does not start, or does not speak what the client does, is refused by name.

use std::time::Duration;

use tutti_plugin_client::wire::PROTOCOL;
use tutti_plugin_client::{ErrorKind, Server, ServerOptions};

use crate::fault::example;
use crate::support::*;

/// The fake server run under `name`, which says what it does.
fn spawn(rig: &Rig, name: &str, limit: Duration) -> (ErrorKind, String) {
    let path = rig.path(&format!("{name}{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(example("plugin-server-fake"), &path).unwrap();
    let mut options = ServerOptions::new(path);
    options.spawn_limit = limit;
    let error = Server::spawn(options).expect_err("not a server");
    (error.kind(), error.reason().to_owned())
}

#[test]
fn a_server_of_another_version_or_protocol_is_refused() {
    let rig = Rig::new();
    let version = env!("CARGO_PKG_VERSION");
    let (kind, reason) = spawn(&rig, "fake-other-version", LIMIT);
    assert_eq!(kind, ErrorKind::Incompatible, "{reason}");
    assert!(reason.contains(&format!("{version}-other")), "{reason}");
    let (kind, reason) = spawn(&rig, "fake-other-protocol", LIMIT);
    assert_eq!(kind, ErrorKind::Incompatible, "{reason}");
    let theirs = format!("speaks protocol {} ", PROTOCOL + 1);
    let ours = format!("this client protocol {PROTOCOL} ");
    assert!(reason.contains(&theirs), "{reason}");
    assert!(reason.contains(&ours), "{reason}");
}

#[test]
fn a_server_that_says_nothing_or_ends_is_refused() {
    let rig = Rig::new();
    let (kind, reason) = spawn(&rig, "fake-silent", Duration::from_millis(200));
    assert_eq!(kind, ErrorKind::TimedOut, "{reason}");
    let (kind, reason) = spawn(&rig, "fake-exits", LIMIT);
    assert_eq!(kind, ErrorKind::Gone, "{reason}");
    assert!(reason.contains('7'), "the exit status: {reason}");
    let missing = Server::spawn(ServerOptions::new(rig.path("nothing"))).expect_err("no file");
    assert_eq!(missing.kind(), ErrorKind::NotFound, "{missing}");
}
