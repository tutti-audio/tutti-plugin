use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Where a preset is that a plugin loads itself, as `load_preset` takes it and a
/// [`Notice`](crate::Notice) says it.
///
/// You can pass a path wherever a `load_preset` takes a location, as text or as a path, owned or
/// borrowed: it is a [`File`](Self::File).
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::PresetLocation;
///
/// let file = PresetLocation::from("/presets/pad.fxp");
/// assert_eq!(file, PresetLocation::File("/presets/pad.fxp".into()));
/// assert_ne!(file, PresetLocation::Plugin);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PresetLocation {
    /// A preset in a file, or in a directory, of this computer.
    ///
    /// With the `serde` feature the path is a string in a text format, which a path that is not
    /// UTF-8 cannot be saved in. A binary format keeps every path, as the system encodes it.
    ///
    /// On a system other than unix and Windows, such as `wasm32-unknown-unknown`, a binary format
    /// reads a path saved on unix or Windows if it is text, and writes the form unix reads.
    File(#[cfg_attr(feature = "serde", serde(with = "path"))] PathBuf),
    /// A preset inside the plugin itself.
    Plugin,
}

impl<P: AsRef<OsStr> + ?Sized> From<&P> for PresetLocation {
    fn from(path: &P) -> PresetLocation {
        PresetLocation::File(Path::new(path).to_path_buf())
    }
}

impl From<PathBuf> for PresetLocation {
    fn from(path: PathBuf) -> PresetLocation {
        PresetLocation::File(path)
    }
}

impl From<String> for PresetLocation {
    fn from(path: String) -> PresetLocation {
        PresetLocation::File(path.into())
    }
}

impl From<OsString> for PresetLocation {
    fn from(path: OsString) -> PresetLocation {
        PresetLocation::File(path.into())
    }
}

/// A path as a string for people, and as the system's own bytes otherwise, which keeps every path.
#[cfg(feature = "serde")]
mod path {
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    // `serde` reads and writes an `OsString` on unix and Windows alone.
    #[cfg(not(any(unix, windows)))]
    use super::text_path::{deserialize as deserialize_bytes, serialize as serialize_bytes};

    pub(super) fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            path.serialize(serializer)
        } else {
            serialize_bytes(path, serializer)
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PathBuf, D::Error> {
        if deserializer.is_human_readable() {
            PathBuf::deserialize(deserializer)
        } else {
            deserialize_bytes(deserializer)
        }
    }

    #[cfg(any(unix, windows))]
    fn serialize_bytes<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        path.as_os_str().serialize(serializer)
    }

    #[cfg(any(unix, windows))]
    fn deserialize_bytes<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
        std::ffi::OsString::deserialize(deserializer).map(PathBuf::from)
    }
}

/// The binary form of a path on the systems where `serde` has none: the one it writes on unix and
/// Windows, of which a path that is text can be read and written anywhere.
#[cfg(all(feature = "serde", any(test, not(any(unix, windows)))))]
mod text_path {
    use std::path::{Path, PathBuf};

    use serde::de::Error as _;
    use serde::ser::Error as _;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    /// An `OsString` as `serde` writes it.
    #[derive(Serialize, Deserialize)]
    #[serde(rename = "OsString")]
    enum Encoded {
        Unix(Vec<u8>),
        Windows(Vec<u16>),
    }

    pub(super) fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        let text = path
            .to_str()
            .ok_or_else(|| S::Error::custom("the path is not UTF-8"))?;
        Encoded::Unix(text.as_bytes().to_vec()).serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PathBuf, D::Error> {
        let text = match Encoded::deserialize(deserializer)? {
            Encoded::Unix(bytes) => String::from_utf8(bytes).map_err(D::Error::custom)?,
            Encoded::Windows(units) => String::from_utf16(&units).map_err(D::Error::custom)?,
        };
        Ok(PathBuf::from(text))
    }
}

#[cfg(all(test, feature = "serde"))]
mod tests {
    use super::*;

    /// A path as a system other than unix and Windows reads and writes it.
    #[derive(Debug, serde::Serialize, serde::Deserialize)]
    struct Elsewhere(#[serde(with = "text_path")] PathBuf);

    /// `postcard`'s bytes of the path `a`: the variant of the system that wrote it, the length and
    /// the units.
    const FROM_UNIX: [u8; 3] = [0, 1, b'a'];
    const FROM_WINDOWS: [u8; 3] = [1, 1, b'a'];

    fn read(bytes: &[u8]) -> Result<PathBuf, postcard::Error> {
        postcard::from_bytes(bytes).map(|Elsewhere(path)| path)
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_file_is_saved_in_the_form_of_the_system_that_saves_it() {
        let here = if cfg!(unix) { FROM_UNIX } else { FROM_WINDOWS };
        // `File` is the first variant.
        let expected = [&[0], &here[..]].concat();
        let location = PresetLocation::from("a");
        assert_eq!(postcard::to_allocvec(&location).unwrap(), expected);
        let read: PresetLocation = postcard::from_bytes(&expected).unwrap();
        assert_eq!(read, location);
    }

    #[test]
    fn another_system_reads_a_path_of_unix_or_windows() {
        assert_eq!(read(&FROM_UNIX).unwrap(), Path::new("a"));
        assert_eq!(read(&FROM_WINDOWS).unwrap(), Path::new("a"));
    }

    #[test]
    fn another_system_writes_the_form_unix_reads() {
        let bytes = postcard::to_allocvec(&Elsewhere("a".into())).unwrap();
        assert_eq!(bytes, FROM_UNIX);
    }

    #[test]
    fn another_system_refuses_a_path_that_is_not_text() {
        // The byte 0xFF, and the surrogate 0xD800 alone.
        assert!(read(&[0, 1, 0xFF]).is_err());
        assert!(read(&[1, 1, 0x80, 0xB0, 0x03]).is_err());
    }
}
