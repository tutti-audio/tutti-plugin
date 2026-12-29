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
        let error = serde_json::from_str::<State>(&json).unwrap_err();
        assert!(error.to_string().contains("not base64 text"), "{error}");
    }
}

/// A format without a null, such as TOML, leaves out the part that is `None`.
#[cfg(feature = "serde")]
#[test]
fn a_state_without_a_controller_is_read() {
    let json = r#"{"component":"Zg==","pending":[]}"#;
    assert_eq!(
        serde_json::from_str::<State>(json).unwrap(),
        State::new(b"f".to_vec())
    );
}

/// A state in a flattened field, read from a binary format that says what its values are, as
/// MessagePack and CBOR do. The data is also base64 text, and is not taken for it.
#[cfg(feature = "serde")]
#[test]
fn bytes_in_a_flattened_state_stay_as_they_are() {
    use serde::Deserialize as _;
    use serde::de::value::{Error, MapDeserializer, SeqDeserializer};
    use serde::de::{Deserializer, IntoDeserializer, Visitor};

    #[derive(serde::Deserialize)]
    struct Track {
        #[serde(flatten)]
        plugin: State,
    }

    /// A value of such a format.
    enum Binary {
        Borrowed(&'static [u8]),
        Owned(Vec<u8>),
        EmptyList,
    }

    impl<'de> Deserializer<'de> for Binary {
        type Error = Error;

        fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            match self {
                Binary::Borrowed(data) => visitor.visit_borrowed_bytes(data),
                Binary::Owned(data) => visitor.visit_byte_buf(data),
                Binary::EmptyList => {
                    visitor.visit_seq(SeqDeserializer::new(std::iter::empty::<u8>()))
                }
            }
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
            option unit unit_struct newtype_struct seq tuple tuple_struct map struct enum
            identifier ignored_any
        }

        fn is_human_readable(&self) -> bool {
            false
        }
    }

    impl IntoDeserializer<'_> for Binary {
        type Deserializer = Binary;

        fn into_deserializer(self) -> Binary {
            self
        }
    }

    let fields = [
        ("component", Binary::Borrowed(b"Zm9v")),
        ("controller", Binary::Owned(vec![0, 255])),
        ("pending", Binary::EmptyList),
    ];
    let track = Track::deserialize(MapDeserializer::new(fields.into_iter())).unwrap();
    assert_eq!(track.plugin.component, b"Zm9v");
    assert_eq!(track.plugin.controller, Some(vec![0, 255]));
}
