use tutti_plugin_types::State;

#[test]
fn a_state_of_a_component_alone_has_nothing_else() {
    let state = State::new(vec![1, 2]);
    assert_eq!(state.component, [1, 2]);
    assert_eq!(state.controller, None);
    assert_eq!(state.pending, []);
    assert_eq!(State::default(), State::new(Vec::new()));
}

/// Both parts, an empty controller's part kept apart from none, and a value beside them.
#[cfg(feature = "serde")]
#[test]
fn a_state_round_trips() {
    use tutti_param::ParamId;
    use tutti_units::Normalized;

    let mut full = State::new(vec![0, 127, 255]);
    full.controller = Some(vec![3]);
    full.pending = vec![(ParamId::new(7), Normalized::new(0.25).unwrap())];
    let mut empty = State::new(Vec::new());
    empty.controller = Some(Vec::new());
    for state in [full, empty, State::new(vec![9])] {
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<State>(&json).unwrap(), state);
        let bytes = postcard::to_allocvec(&state).unwrap();
        assert_eq!(postcard::from_bytes::<State>(&bytes).unwrap(), state);
    }
}

/// The bytes are written as bytes: in postcard, a length and the bytes as they are.
#[cfg(feature = "serde")]
#[test]
fn the_parts_are_serialized_as_bytes() {
    let mut state = State::new(vec![200, 201]);
    state.controller = Some(vec![202]);
    assert_eq!(
        postcard::to_allocvec(&state).unwrap(),
        [2, 200, 201, 1, 1, 202, 0]
    );
}

/// In a format for people the parts are base64 text. The pairs are test vectors of RFC 4648,
/// section 10.
#[cfg(feature = "serde")]
#[test]
fn the_parts_are_base64_text_in_json() {
    for (data, text) in [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foobar", "Zm9vYmFy"),
    ] {
        let mut state = State::new(data.into());
        state.controller = Some(b"foob".to_vec());
        let json = format!(r#"{{"component":"{text}","controller":"Zm9vYg==","pending":[]}}"#);
        assert_eq!(serde_json::to_string(&state).unwrap(), json);
        assert_eq!(serde_json::from_str::<State>(&json).unwrap(), state);
    }
    let none = r#"{"component":"Zg==","controller":null,"pending":[]}"#;
    assert_eq!(
        serde_json::to_string(&State::new(b"f".to_vec())).unwrap(),
        none
    );
}

/// A project file that was cut or changed is an error, and never data the plugin did not write.
#[cfg(feature = "serde")]
#[test]
fn text_that_is_not_base64_is_refused() {
    for text in ["Zg", "Zg=", "Z", "Zg==Zg==", "Zm 8="] {
        let json = format!(r#"{{"component":"{text}","controller":null,"pending":[]}}"#);
        assert!(serde_json::from_str::<State>(&json).is_err(), "{text}");
    }
}
