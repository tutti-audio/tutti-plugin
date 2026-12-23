use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use tutti_plugin_db::{Fingerprint, Format, IoKind, PluginFile, SearchFolder, SkippedKind};

use super::stamp;

/// How a fingerprint is computed: the module file's stamp and the stamps of its companions. Bumped whenever that
/// changes, so a stored fingerprint of another scheme never matches.
const SCHEME: u8 = 1;

/// The bundle file that names a macOS bundle's executable, and whose change means another listing.
const INFO_PLIST: &str = "Info.plist";

/// Why one file is not a plugin file.
#[derive(Debug)]
#[non_exhaustive]
pub enum PluginFileError {
    /// The file system answered with an error.
    Io(io::Error),
    /// A path of the file holds bytes that are not text: it can never be a record.
    NotUtf8,
    /// The path is a bundle with no module for this OS and architecture.
    NoModuleForArch,
    /// The path is a link whose target is missing.
    Dangling,
    /// This build has no binding for the format.
    Unsupported(Format),
}

impl PluginFileError {
    /// The reason a search records for a file it skips.
    pub(crate) fn skipped_kind(&self) -> SkippedKind {
        match self {
            PluginFileError::Io(error) => SkippedKind::Unreadable(io_kind(error.kind())),
            PluginFileError::NotUtf8 => SkippedKind::NotUtf8,
            PluginFileError::NoModuleForArch => SkippedKind::NoModuleForArch,
            PluginFileError::Dangling => SkippedKind::Dangling,
            // A search looks only for the formats it has a binding for.
            PluginFileError::Unsupported(_) => SkippedKind::Unreadable(IoKind::Other),
        }
    }
}

impl fmt::Display for PluginFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PluginFileError::Io(error) => write!(f, "the file system refused: {error}"),
            PluginFileError::NotUtf8 => f.write_str("a path of the file is not text"),
            PluginFileError::NoModuleForArch => {
                f.write_str("the bundle holds no module for this OS and architecture")
            }
            PluginFileError::Dangling => f.write_str("the link's target is missing"),
            PluginFileError::Unsupported(format) => {
                write!(f, "this build has no {format} binding")
            }
        }
    }
}

impl Error for PluginFileError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            PluginFileError::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for PluginFileError {
    fn from(error: io::Error) -> Self {
        PluginFileError::Io(error)
    }
}

/// Whether this build has a binding for `format`.
pub(crate) fn has_binding(format: Format) -> bool {
    (cfg!(feature = "clap") && format == Format::Clap)
        || (cfg!(feature = "vst3") && format == Format::Vst3)
}

/// What a loader's or the file system's I/O error is, as a record records it.
pub(crate) fn io_kind(kind: io::ErrorKind) -> IoKind {
    match kind {
        io::ErrorKind::NotFound => IoKind::NotFound,
        io::ErrorKind::PermissionDenied => IoKind::PermissionDenied,
        _ => IoKind::Other,
    }
}

/// The plugin file at `path`, read without a search: for an app that already has the plugin's saved path.
///
/// The file ranks first (`group` 0, `index` 0) under its own folder. A relative `path` is made absolute against the
/// working directory, as a search makes its folders, and the result's `load_path` is that absolute path: the path a
/// loader opens, from whatever directory the loader runs in. The extension is not checked: the caller names the
/// format.
///
/// This reads the file system and blocks as long as the OS takes: a dead network mount blocks it, and the
/// caller runs it on a thread of its own.
///
/// # Errors
///
/// [`PluginFileError`]: the path is missing or unreadable, a link without a target, not text, a bundle without a
/// module for this OS, or of a format this build has no binding for.
///
/// ```no_run
/// use tutti_plugin_db::Format;
/// use tutti_plugin_scan::plugin_file_at;
///
/// // The app saved this path when it last listed the plugin; the file's stamp is read now.
/// let file = plugin_file_at("/usr/lib/clap/example.clap", Format::Clap)?;
/// println!("{} loads from {}", file.path.display(), file.load_path.display());
/// # Ok::<(), tutti_plugin_scan::PluginFileError>(())
/// ```
pub fn plugin_file_at(
    path: impl AsRef<Path>,
    format: Format,
) -> Result<PluginFile, PluginFileError> {
    let path = std::path::absolute(path.as_ref())?;
    let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
    read_plugin_file(
        &path,
        format,
        SearchFolder {
            path: folder,
            group: 0,
            index: 0,
        },
    )
}

/// Reads the file at `load_path`: its canonical path, and the fingerprint of its module and companions.
pub(crate) fn read_plugin_file(
    load_path: &Path,
    format: Format,
    folder: SearchFolder,
) -> Result<PluginFile, PluginFileError> {
    let canonical = std::fs::canonicalize(load_path).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound && load_path.symlink_metadata().is_ok() {
            PluginFileError::Dangling
        } else {
            PluginFileError::Io(error)
        }
    })?;
    let (Some(canonical), Some(_)) = (canonical.to_str(), load_path.to_str()) else {
        return Err(PluginFileError::NotUtf8);
    };
    let module = module_of(format, load_path)?;
    let mut companions = BTreeMap::new();
    if load_path.is_dir() {
        match stamp::read(&load_path.join("Contents").join(INFO_PLIST)) {
            Ok(stamp) => {
                companions.insert(INFO_PLIST.to_owned(), stamp);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(PluginFile {
        path: PathBuf::from(strip_verbatim(canonical)),
        load_path: load_path.to_path_buf(),
        format,
        folder,
        fingerprint: Fingerprint {
            scheme: SCHEME,
            module: stamp::read(&module)?,
            companions,
        },
    })
}

/// The file the OS loader opens for the plugin found at `load_path`: the file itself, or the binary of a bundle.
pub(crate) fn module_of(format: Format, load_path: &Path) -> Result<PathBuf, PluginFileError> {
    let module = match format {
        #[cfg(feature = "clap")]
        Format::Clap => tutti_clap::module_file(load_path),
        #[cfg(feature = "vst3")]
        Format::Vst3 if load_path.is_dir() => {
            tutti_vst3::module_binary(load_path).map_err(|_| PluginFileError::NoModuleForArch)?
        }
        #[cfg(feature = "vst3")]
        Format::Vst3 => load_path.to_path_buf(),
        other => return Err(PluginFileError::Unsupported(other)),
    };
    if module.is_file() {
        Ok(module)
    } else {
        Err(PluginFileError::NoModuleForArch)
    }
}

/// Windows' canonical paths carry the `\\?\` prefix, which a path is stored without: `\\?\C:\x` is `C:\x` and
/// `\\?\UNC\srv\share\x` is `\\srv\share\x`; any other verbatim path is kept. Only Windows has canonical paths of that
/// form, so elsewhere the path is returned as it is.
fn strip_verbatim(path: &str) -> String {
    if !cfg!(windows) {
        return path.to_owned();
    }
    strip_verbatim_prefix(path).unwrap_or_else(|| path.to_owned())
}

/// The rule of [`strip_verbatim`] on any host: `None` when the path is not one it rewrites.
fn strip_verbatim_prefix(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\?\")?;
    if let Some(share) = rest.strip_prefix(r"UNC\") {
        return Some(format!(r"\\{share}"));
    }
    let mut chars = rest.chars();
    let (drive, colon) = (chars.next()?, chars.next()?);
    let on_drive = drive.is_ascii_alphabetic() && colon == ':';
    (on_drive && matches!(chars.next(), None | Some('\\'))).then(|| rest.to_owned())
}

#[cfg(test)]
mod tests {
    use super::strip_verbatim_prefix;

    #[test]
    fn a_verbatim_drive_path_loses_its_prefix() {
        assert_eq!(
            strip_verbatim_prefix(r"\\?\C:\Program Files\x.clap").as_deref(),
            Some(r"C:\Program Files\x.clap")
        );
        assert_eq!(strip_verbatim_prefix(r"\\?\d:").as_deref(), Some("d:"));
    }

    #[test]
    fn a_verbatim_unc_path_becomes_a_unc_path() {
        assert_eq!(
            strip_verbatim_prefix(r"\\?\UNC\srv\share\x.vst3").as_deref(),
            Some(r"\\srv\share\x.vst3")
        );
    }

    #[test]
    fn any_other_path_is_kept() {
        for kept in [
            r"\\?\Volume{1b}\x.clap",
            r"\\?\C:x",
            r"\\?\1:\x",
            r"C:\x.clap",
            r"\\srv\share\x.clap",
            "/usr/lib/clap/x.clap",
            r"\\?\",
        ] {
            assert_eq!(strip_verbatim_prefix(kept), None, "{kept}");
        }
    }
}
