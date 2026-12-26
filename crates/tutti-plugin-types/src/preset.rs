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
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(super) fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            path.serialize(serializer)
        } else {
            path.as_os_str().serialize(serializer)
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PathBuf, D::Error> {
        if deserializer.is_human_readable() {
            PathBuf::deserialize(deserializer)
        } else {
            OsString::deserialize(deserializer).map(PathBuf::from)
        }
    }
}
