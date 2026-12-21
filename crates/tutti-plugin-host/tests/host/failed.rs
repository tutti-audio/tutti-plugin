use std::error::Error as _;

use tutti_plugin_host::{Error, ErrorKind, Failed};

fn busy() -> Error {
    Error::new(ErrorKind::Busy, "close: the audio-thread role is held")
        .with_source(std::io::Error::other("held"))
}

#[test]
fn a_failed_call_hands_the_value_back_with_its_cause() {
    let failed = Failed::new(vec![1, 2, 3], busy());
    assert_eq!(failed.error().kind(), ErrorKind::Busy);
    let (value, error) = failed.into_parts();
    assert_eq!(value, [1, 2, 3]);
    assert_eq!(error.kind(), ErrorKind::Busy);
}

#[test]
fn into_inner_is_the_value() {
    assert_eq!(Failed::new("plugin", busy()).into_inner(), "plugin");
}

#[test]
fn a_failed_call_converts_into_its_error_and_keeps_the_cause() {
    let error: Error = Failed::new((), busy()).into();
    assert_eq!(error.kind(), ErrorKind::Busy);
    assert_eq!(error.source().unwrap().to_string(), "held");
}

#[test]
fn display_says_what_did_not_happen_and_the_source_is_the_cause() {
    let failed = Failed::new((), busy());
    assert_eq!(failed.to_string(), "the call did not happen");
    assert_eq!(
        failed.source().unwrap().to_string(),
        "close: the audio-thread role is held"
    );
}
