use std::error::Error as _;
use tutti_plugin_types::{Error, ErrorKind};

#[derive(Debug)]
struct Cause;
impl std::fmt::Display for Cause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the cause")
    }
}
impl std::error::Error for Cause {}

#[test]
fn display_is_the_reason_and_kind_round_trips() {
    let e = Error::new(ErrorKind::Busy, "load: another call holds the module");
    assert_eq!(e.to_string(), "load: another call holds the module");
    assert_eq!(e.kind(), ErrorKind::Busy);
    assert!(e.source().is_none());
}

#[test]
fn source_is_the_cause_and_display_leaves_it_out() {
    let e = Error::new(ErrorKind::Io, "load: open").with_source(Cause);
    assert_eq!(e.to_string(), "load: open");
    assert_eq!(e.source().unwrap().to_string(), "the cause");
}

#[test]
fn with_source_replaces_the_earlier_cause() {
    let e = Error::new(ErrorKind::Io, "x")
        .with_source("first")
        .with_source("second");
    assert_eq!(e.source().unwrap().to_string(), "second");
}

#[test]
fn error_is_send_sync_static() {
    fn check<T: Send + Sync + 'static>() {}
    check::<Error>();
    check::<ErrorKind>();
}
