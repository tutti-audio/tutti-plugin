use std::error::Error as _;
use tutti_plugin_types::{Error, ErrorKind, InstanceId};

#[derive(Debug)]
struct Outer(std::io::Error);
impl std::fmt::Display for Outer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("outer")
    }
}
impl std::error::Error for Outer {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

#[test]
fn error_crosses_with_its_cause_chain_as_text() {
    let e = Error::new(ErrorKind::Panicked, "process: the plugin panicked")
        .with_source(Outer(std::io::Error::other("inner")));
    let json = serde_json::to_string(&e).unwrap();
    assert_eq!(
        json,
        r#"{"kind":"Panicked","reason":"process: the plugin panicked","source":"outer: inner"}"#
    );
    let back: Error = serde_json::from_str(&json).unwrap();
    assert_eq!(back.kind(), ErrorKind::Panicked);
    assert_eq!(back.to_string(), "process: the plugin panicked");
    assert_eq!(back.source().unwrap().to_string(), "outer: inner");
}

#[test]
fn no_cause_stays_none() {
    let e = Error::new(ErrorKind::Busy, "x");
    let json = serde_json::to_string(&e).unwrap();
    assert_eq!(json, r#"{"kind":"Busy","reason":"x","source":null}"#);
    assert!(
        serde_json::from_str::<Error>(&json)
            .unwrap()
            .source()
            .is_none()
    );
}

#[test]
fn an_unknown_kind_is_refused() {
    assert!(
        serde_json::from_str::<Error>(r#"{"kind":"Nope","reason":"x","source":null}"#).is_err()
    );
}

#[test]
fn instance_id_is_its_number() {
    assert_eq!(serde_json::to_string(&InstanceId(9)).unwrap(), "9");
    assert_eq!(
        serde_json::from_str::<InstanceId>("9").unwrap(),
        InstanceId(9)
    );
}
