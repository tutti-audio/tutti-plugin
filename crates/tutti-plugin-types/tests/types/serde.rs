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

mod param {
    use tutti_plugin_types::{ParamFlags, ParamId, ParamInfo, ParamRange};

    fn sample() -> ParamInfo {
        ParamInfo::new(
            ParamId::new(9),
            "Mode".to_owned(),
            vec!["Osc".to_owned()],
            ParamRange::new(0.0..=3.0)
                .unwrap()
                .with_steps(3.try_into().unwrap())
                .unwrap(),
            2.0,
            ParamFlags::AUTOMATABLE | ParamFlags::ENUM,
        )
        .unwrap()
    }

    #[test]
    fn a_param_info_round_trips() {
        let p = sample();
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<ParamInfo>(&json).unwrap(), p);
    }

    #[test]
    fn the_wire_form_is_pinned() {
        let json = serde_json::to_value(sample()).unwrap();
        assert_eq!(json["id"], 9);
        assert_eq!(json["default"], 2.0);
        assert_eq!(json["flags"], "AUTOMATABLE | ENUM");
        assert_eq!(json["range"]["steps"], 3);
    }

    #[test]
    fn a_default_outside_the_range_is_refused_on_read() {
        let mut json = serde_json::to_value(sample()).unwrap();
        json["default"] = serde_json::json!(3.5);
        let e = serde_json::from_value::<ParamInfo>(json).unwrap_err();
        assert!(e.to_string().contains("not in the range 0..=3"), "{e}");
    }

    #[test]
    fn an_inverted_range_is_refused_on_read() {
        let mut json = serde_json::to_value(sample()).unwrap();
        json["range"] = serde_json::json!({ "start": 3.0, "end": 0.0, "steps": null });
        assert!(serde_json::from_value::<ParamInfo>(json).is_err());
    }

    #[test]
    fn an_unknown_flag_name_is_refused_on_read() {
        assert!(serde_json::from_str::<ParamFlags>("\"AUTOMATABLE | LOUD\"").is_err());
        assert_eq!(
            serde_json::from_str::<ParamFlags>("\"HIDDEN | BYPASS\"").unwrap(),
            ParamFlags::HIDDEN | ParamFlags::BYPASS
        );
    }
}
