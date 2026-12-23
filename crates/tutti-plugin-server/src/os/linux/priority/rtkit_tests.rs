use std::io;
use std::os::unix::net::UnixListener;

use rustix::process::Rlimit;
use zbus::Address;

use super::{lowered, request};

fn bus_at(path: &std::path::Path) -> zbus::Result<Address> {
    format!("unix:path={}", path.display()).parse()
}

#[test]
fn a_bus_that_is_not_there_is_the_cause() {
    let folder = tempfile::tempdir().unwrap();
    let cause = request(bus_at(&folder.path().join("no-bus")), 70).unwrap_err();
    assert!(
        cause.to_string().contains("No such file or directory"),
        "{cause}"
    );
}

#[test]
fn a_bus_that_answers_nothing_ends_the_ask() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("silent-bus");
    // It takes the connection into its backlog and never reads or writes.
    let _listener = UnixListener::bind(&path).unwrap();
    let cause = request(bus_at(&path), 70).unwrap_err();
    let kind = cause
        .downcast_ref::<zruntime::TimedOut>()
        .map(|&timed_out| io::Error::from(timed_out).kind());
    assert_eq!(kind, Some(io::ErrorKind::TimedOut), "{cause}");
}

#[test]
fn a_limit_is_brought_down_to_the_service_s_and_never_up() {
    let limit = |current, maximum| Rlimit { current, maximum };
    assert_eq!(
        lowered(limit(None, None), 200_000),
        limit(Some(200_000), Some(200_000))
    );
    assert_eq!(
        lowered(limit(Some(50_000), None), 200_000),
        limit(Some(50_000), Some(200_000))
    );
    assert_eq!(
        lowered(limit(Some(50_000), Some(100_000)), 200_000),
        limit(Some(50_000), Some(100_000))
    );
}
