use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use tutti_plugin_db::{Format, PluginId, PluginInFile};

use crate::{Error, ErrorKind};

/// Which plugin to load: a file, and which of the plugins in it.
///
/// A path alone names the one plugin of a file that has one; for a file with several, [`with_id`](Self::with_id) says
/// which. A row of the plugin database converts into one, with the path the file is to be loaded by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginSource {
    path: PathBuf,
    id: Option<PluginId>,
}

impl PluginSource {
    /// The one plugin of the file at `path`. Its format is the one the file's extension says.
    pub fn new(path: impl Into<PathBuf>) -> PluginSource {
        PluginSource {
            path: path.into(),
            id: None,
        }
    }

    /// The plugin `id` of the file. Its format is the id's, whatever the file is called.
    #[must_use]
    pub fn with_id(mut self, id: PluginId) -> PluginSource {
        self.id = Some(id);
        self
    }

    /// The file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Which plugin of the file, if it was said.
    pub fn id(&self) -> Option<&PluginId> {
        self.id.as_ref()
    }

    /// The format the file is opened as: the id's, or without one the extension's.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidInput`] for a file without an id whose name says no format.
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
        PluginSource::new(&found.file.file.load_path).with_id(found.plugin.id.clone())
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
