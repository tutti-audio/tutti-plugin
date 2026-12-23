use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use tutti_plugin_db::{Format, PluginId, PluginInFile};

use crate::{Error, ErrorKind};

/// Which plugin to load.
///
/// This is usually the path of a plugin file, and you can pass a path wherever a `PluginSource` is expected, as text
/// or as a path, owned or borrowed. If the file holds several plugins, add the id of the one you want with
/// [`with_id`](Self::with_id). A plugin found by a scan can be converted into a source.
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginSource {
    path: PathBuf,
    id: Option<PluginId>,
}

impl PluginSource {
    /// Creates a source for the only plugin in a file.
    pub fn new(path: impl Into<PathBuf>) -> PluginSource {
        PluginSource {
            path: path.into(),
            id: None,
        }
    }

    /// Says which plugin of the file to load.
    #[must_use]
    pub fn with_id(mut self, id: PluginId) -> PluginSource {
        self.id = Some(id);
        self
    }

    /// Returns the path of the file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the id set with [`with_id`](Self::with_id).
    pub fn id(&self) -> Option<&PluginId> {
        self.id.as_ref()
    }

    /// Returns the format of the plugin: that of the id, or if there is none, the one the file's extension stands for.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidInput`] if there is no id and the extension is not that of a known format.
    pub fn format(&self) -> Result<Format, Error> {
        match &self.id {
            Some(id) => Ok(id.format()),
            None => Format::from_path(&self.path).ok_or_else(|| {
                Error::new(
                    ErrorKind::InvalidInput,
                    format!(
                        "load: the name of {} says no plugin format",
                        self.path.display()
                    ),
                )
            }),
        }
    }
}

impl From<PluginInFile<'_>> for PluginSource {
    fn from(found: PluginInFile<'_>) -> PluginSource {
        PluginSource::new(&found.record.file.load_path).with_id(found.plugin.id.clone())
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
