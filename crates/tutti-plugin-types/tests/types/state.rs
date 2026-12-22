use tutti_plugin_types::State;

#[test]
fn a_state_of_a_component_alone_has_nothing_else() {
    let state = State::new(vec![1, 2]);
    assert_eq!(state.component, [1, 2]);
    assert_eq!(state.controller, None);
    assert_eq!(state.unapplied, []);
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
    full.unapplied = vec![(ParamId::new(7), Normalized::new(0.25).unwrap())];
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
