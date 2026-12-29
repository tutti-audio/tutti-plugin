use tutti_param::ParamId;
use tutti_units::Normalized;

/// What a state is for, which a plugin may save and restore differently: a preset often leaves out
/// what belongs to one song.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::StatePurpose;
///
/// // The user picked "Save preset" in your menu.
/// let preset_menu = true;
/// let purpose = if preset_menu {
///     StatePurpose::Preset
/// } else {
///     StatePurpose::Project
/// };
/// assert_eq!(purpose, StatePurpose::Preset);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum StatePurpose {
    /// The plugin as it is in a project or song.
    Project,
    /// A preset, to use in another project or on another track.
    Preset,
}

/// The saved state of a plugin: the data the plugin wrote, and any parameter values it had not
/// received yet.
///
/// Store all of it in a project or a preset. It does not say which plugin it is for, so store the
/// plugin's id beside it. With the `serde` feature you can save it in any format you like: the data is
/// base64 text (RFC 4648, the standard alphabet with padding) in a format for people, such as JSON,
/// and plain bytes in a binary one.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::State;
///
/// // What your project file held, given back to a plugin with `restore`.
/// let state = State::new(vec![1, 2, 3]);
/// assert!(state.pending.is_empty());
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct State {
    /// The plugin's own data. Do not change it.
    #[cfg_attr(feature = "serde", serde(with = "data"))]
    pub component: Vec<u8>,
    /// The data of a VST 3 plugin's edit controller, the part that goes with its window. It is
    /// `None` for a plugin with no edit controller, and empty if the controller has nothing to
    /// save.
    #[cfg_attr(feature = "serde", serde(default, with = "optional_data"))]
    pub controller: Option<Vec<u8>>,
    /// Parameter values that the plugin may not have received yet when it was saved, so that they
    /// may be missing from [`component`](Self::component).
    pub pending: Vec<(ParamId, Normalized)>,
}

impl State {
    /// Creates a state from a plugin's own data.
    ///
    /// See [`State`] for an example.
    #[must_use]
    pub fn new(component: Vec<u8>) -> State {
        State {
            component,
            controller: None,
            pending: Vec::new(),
        }
    }
}

/// A plugin's data as base64 text (RFC 4648, the standard alphabet with padding) for people, and as
/// bytes otherwise.
#[cfg(feature = "serde")]
mod data {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::de::{Error, Visitor};
    use serde::{Deserializer, Serializer};

    /// Reads base64 text, and bytes as they are: what `serde` buffers for `flatten` and untagged
    /// enums says that it is for people also when a binary format filled it.
    struct TextOrBytes;

    impl Visitor<'_> for TextOrBytes {
        type Value = Vec<u8>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a plugin's data as base64 text")
        }

        fn visit_str<E: Error>(self, text: &str) -> Result<Vec<u8>, E> {
            STANDARD
                .decode(text)
                .map_err(|e| E::custom(format_args!("a plugin's data is not base64 text: {e}")))
        }

        fn visit_bytes<E: Error>(self, data: &[u8]) -> Result<Vec<u8>, E> {
            Ok(data.to_vec())
        }

        fn visit_byte_buf<E: Error>(self, data: Vec<u8>) -> Result<Vec<u8>, E> {
            Ok(data)
        }
    }

    pub(super) fn serialize<S: Serializer>(data: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.serialize_str(&STANDARD.encode(data))
        } else {
            serde_bytes::serialize(data, serializer)
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<u8>, D::Error> {
        if deserializer.is_human_readable() {
            deserializer.deserialize_str(TextOrBytes)
        } else {
            serde_bytes::deserialize(deserializer)
        }
    }
}

/// As [`data`], for data that may be missing.
#[cfg(feature = "serde")]
mod optional_data {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize)]
    #[serde(transparent)]
    struct Borrowed<'a>(#[serde(serialize_with = "super::data::serialize")] &'a [u8]);

    #[derive(Deserialize)]
    #[serde(transparent)]
    struct Owned(#[serde(deserialize_with = "super::data::deserialize")] Vec<u8>);

    // `serde` calls it with a reference to the field.
    pub(super) fn serialize<S: Serializer>(
        data: &Option<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        data.as_deref().map(Borrowed).serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        Ok(Option::<Owned>::deserialize(deserializer)?.map(|Owned(data)| data))
    }
}
