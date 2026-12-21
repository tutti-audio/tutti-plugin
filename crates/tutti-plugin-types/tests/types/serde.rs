use std::error::Error as _;
use tutti_plugin_types::{Error, ErrorKind, InstanceId};

#[test]
fn error_crosses_as_kind_and_reason_and_loses_its_cause() {
    let e =
        Error::new(ErrorKind::Panicked, "process: the plugin panicked").with_source("deep cause");
    let json = serde_json::to_string(&e).unwrap();
    assert_eq!(
        json,
        r#"{"kind":"Panicked","reason":"process: the plugin panicked"}"#
    );
    let back: Error = serde_json::from_str(&json).unwrap();
    assert_eq!(back.kind(), ErrorKind::Panicked);
    assert_eq!(back.to_string(), "process: the plugin panicked");
    assert!(back.source().is_none());
}

#[test]
fn an_unknown_kind_is_refused() {
    assert!(serde_json::from_str::<Error>(r#"{"kind":"Nope","reason":"x"}"#).is_err());
}

#[test]
fn instance_id_is_its_number() {
    assert_eq!(serde_json::to_string(&InstanceId(9)).unwrap(), "9");
    assert_eq!(
        serde_json::from_str::<InstanceId>("9").unwrap(),
        InstanceId(9)
    );
}
