use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use tutti_plugin_db::{Format, FoundPlugin, PluginId};

use crate::{Error, ErrorKind};

/// Which plugin to load.
///
/// This is usually the path of a plugin file, and you can pass a path wherever a `PluginSource` is
/// expected, as text or as a path, owned or borrowed. If the file holds several plugins, add the id
/// of the one you want with [`with_id`](Self::with_id). A plugin found by a scan can be converted
/// into a source.
///
/// A path stays as you gave it: a relative one stays relative, so loading it again finds the same
/// file only from the same folder.
///
/// A loaded plugin answers the source that loads it again, with the id of the plugin in it: see
/// `Plugin::source` of either hosting.
///
/// # Serde
///
/// With the `serde` feature a source is its optional `path` and its optional `id`. Reading one with
/// neither fails. Writing a path that is not UTF-8 (a Unix path of other bytes, a Windows path with
/// half of a surrogate pair) fails with serde's error, in every format, so your app has to store
/// such a path by its own means.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::PluginSource;
///
/// let source = PluginSource::new("Synths.clap").with_id("clap:com.example.bass".parse()?);
/// # let _ = source;
///
/// // A path from the command line, passed as it is.
/// let path: String = std::env::args().nth(1).unwrap_or_default();
/// let source = PluginSource::from(path);
/// # let _ = source;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PluginSource(Source);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Source {
    /// A plugin of a file: the one with the id, or the only one.
    File(PathBuf, Option<PluginId>),
    /// A plugin the system finds.
    Id(PluginId),
}

impl PluginSource {
    /// Creates a source for the only plugin in a file.
    ///
    /// See [`PluginSource`] for an example.
    pub fn new(path: impl Into<PathBuf>) -> PluginSource {
        PluginSource(Source::File(path.into(), None))
    }

    /// Says which plugin of the file to load.
    ///
    /// With the id of an Audio Unit the source is that id alone: the system finds a unit by its id,
    /// and no file is opened.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use tutti_plugin_types::PluginSource;
    ///
    /// let source = PluginSource::new("Synths.clap").with_id("clap:com.example.bass".parse()?);
    /// assert_eq!(source.path(), Some(Path::new("Synths.clap")));
    ///
    /// let unit = PluginSource::new("Delay.component").with_id("au:aufx/dely/appl".parse()?);
    /// assert_eq!(unit.path(), None);
    /// # Ok::<(), tutti_plugin_types::tutti_plugin_db::ParseIdError>(())
    /// ```
    #[must_use]
    pub fn with_id(self, id: PluginId) -> PluginSource {
        PluginSource(match self.0 {
            Source::File(path, _) if id.format() != Format::Au => Source::File(path, Some(id)),
            Source::File(..) | Source::Id(_) => Source::Id(id),
        })
    }

    /// Returns the path of the file, or `None` for a source made of an id alone.
    pub fn path(&self) -> Option<&Path> {
        match &self.0 {
            Source::File(path, _) => Some(path),
            Source::Id(_) => None,
        }
    }

    /// Returns the id, if the source has one.
    pub fn id(&self) -> Option<&PluginId> {
        match &self.0 {
            Source::File(_, id) => id.as_ref(),
            Source::Id(id) => Some(id),
        }
    }

    /// Returns the format of the plugin: that of the id, or if there is none, the one the file's
    /// extension stands for.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidInput`] if there is no id and the extension is not that of a known
    /// format.
    pub fn format(&self) -> Result<Format, Error> {
        match &self.0 {
            Source::File(_, Some(id)) | Source::Id(id) => Ok(id.format()),
            Source::File(path, None) => Format::from_path(path).ok_or_else(|| {
                Error::new(
                    ErrorKind::InvalidInput,
                    format!("load: the name of {} says no plugin format", path.display()),
                )
            }),
        }
    }
}

/// A plugin the system finds by its id: an Audio Unit. A CLAP or VST 3 plugin is in a file, whose
/// path the source needs too.
impl From<PluginId> for PluginSource {
    fn from(id: PluginId) -> PluginSource {
        PluginSource(Source::Id(id))
    }
}

impl From<FoundPlugin<'_>> for PluginSource {
    fn from(found: FoundPlugin<'_>) -> PluginSource {
        let id = found.plugin.id.clone();
        match found.record {
            Some(record) => PluginSource::new(&record.file.load_path).with_id(id),
            None => id.into(),
        }
    }
}

impl<P: AsRef<OsStr> + ?Sized> From<&P> for PluginSource {
    fn from(path: &P) -> PluginSource {
        PluginSource::new(path.as_ref())
    }
}

impl From<PathBuf> for PluginSource {
    fn from(path: PathBuf) -> PluginSource {
        PluginSource::new(path)
    }
}

impl From<String> for PluginSource {
    fn from(path: String) -> PluginSource {
        PluginSource::new(path)
    }
}

impl From<OsString> for PluginSource {
    fn from(path: OsString) -> PluginSource {
        PluginSource::new(path)
    }
}

/// The serialized form: the two parts of a source, by name.
#[cfg(feature = "serde")]
mod named {
    use std::path::PathBuf;

    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use tutti_plugin_db::PluginId;

    use super::PluginSource;

    #[derive(Serialize, Deserialize)]
    #[serde(rename = "PluginSource")]
    struct Named<P, I> {
        path: Option<P>,
        id: Option<I>,
    }

    impl Serialize for PluginSource {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            Named {
                path: self.path(),
                id: self.id(),
            }
            .serialize(serializer)
        }
    }

    impl<'de> Deserialize<'de> for PluginSource {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let Named { path, id } = Named::<PathBuf, PluginId>::deserialize(deserializer)?;
            match (path, id) {
                (Some(path), Some(id)) => Ok(PluginSource::new(path).with_id(id)),
                (Some(path), None) => Ok(PluginSource::new(path)),
                (None, Some(id)) => Ok(PluginSource::from(id)),
                (None, None) => Err(D::Error::custom(
                    "a plugin source has neither a path nor an id",
                )),
            }
        }
    }
}
