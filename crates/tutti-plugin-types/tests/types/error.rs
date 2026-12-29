use std::error::Error as _;
use tutti_plugin_types::tutti_plugin_db::PluginId;
use tutti_plugin_types::{Error, ErrorKind, PluginSource};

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

#[test]
fn a_plugin_is_named_once() {
    let id: PluginId = "clap:com.example.bass".parse().expect("an id");
    for (source, ending) in [
        (PluginSource::new("a.clap"), " (file a.clap)"),
        (
            PluginSource::new("a.clap").with_id(id.clone()),
            " (plugin clap:com.example.bass in a.clap)",
        ),
        (PluginSource::from(id), " (plugin clap:com.example.bass)"),
    ] {
        let error = Error::new(ErrorKind::Refused, "load: no").with_plugin(&source);
        assert_eq!(error.reason(), format!("load: no{ending}"));
        let again = error.with_plugin(&source);
        assert_eq!(again.reason(), format!("load: no{ending}"));
        assert_eq!(again.kind(), ErrorKind::Refused);
    }
    // The file alone says less than the plugin of it that the error has.
    let file = PluginSource::new("a.clap");
    let plugin = file.clone().with_id("clap:x".parse().expect("an id"));
    let error = Error::new(ErrorKind::Refused, "load: no").with_plugin(&plugin);
    assert_eq!(
        error.with_plugin(&file).reason(),
        "load: no (plugin clap:x in a.clap)"
    );
    let other = Error::new(ErrorKind::Refused, "load: no in a.clap)").with_plugin(&file);
    assert_eq!(other.reason(), "load: no in a.clap) (file a.clap)");
}

#[test]
fn a_clone_has_the_same_kind_reason_and_cause() {
    let error = Error::new(ErrorKind::Io, "load: no").with_source(Cause);
    let clone = error.clone();
    assert_eq!(clone.kind(), ErrorKind::Io);
    assert_eq!(clone.reason(), "load: no");
    let cause = |error: &Error| std::ptr::from_ref(error.source().expect("a cause")).cast::<u8>();
    assert_eq!(cause(&clone), cause(&error), "one cause, shared");
    drop(error);
    assert_eq!(clone.source().expect("a cause").to_string(), "the cause");
}
