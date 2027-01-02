//! The presets of a plugin, as [`Scanner::presets`](crate::Scanner::presets) lists them.

use std::error::Error;
use std::fmt;

use serde::{Deserialize, Serialize};
use tutti_plugin_db::{FailureKind, PluginId};
use tutti_plugin_types::PresetLocation;

use crate::NotRecorded;
use crate::NotScanned;

/// The presets of a plugin that are installed on this computer, made by
/// [`Scanner::presets`](crate::Scanner::presets).
///
/// It is plain data: keep it, or save it with `serde`.
///
/// # Examples
///
/// ```
/// use tutti_plugin_scan::Presets;
///
/// fn show(found: &Presets) {
///     for preset in &found.presets {
///         println!("{} by {}", preset.name, preset.creators.join(", "));
///     }
///     if !found.limits_reached.is_empty() {
///         println!("there are more than are listed: {:?}", found.limits_reached);
///     }
/// }
/// # show(&Presets::default());
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Presets {
    /// The presets, in the order they were found.
    pub presets: Vec<Preset>,
    /// What could not be read, and why. The rest is listed all the same.
    pub skipped: Vec<SkippedPreset>,
    /// The bounds that were hit, so that presets may be missing. Empty when all of them are listed.
    /// The bounds are in [`Limits`](crate::Limits).
    pub limits_reached: Vec<PresetLimit>,
}

/// A preset of a plugin.
///
/// # Examples
///
/// Load a preset of a CLAP plugin or an Audio Unit: pass its [`location`](Self::location) and
/// [`key`](Self::key) to the plugin's `load_preset`. A VST 3 preset is a `.vstpreset` file at the
/// location, whose state your app reads and restores.
///
/// ```
/// use tutti_plugin_scan::Preset;
/// use tutti_plugin_scan::tutti_plugin_types::PresetLocation;
///
/// fn load(preset: &Preset, load_preset: impl FnOnce(PresetLocation, Option<&str>)) {
///     load_preset(preset.location.clone(), preset.key.as_deref());
/// }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preset {
    /// The name to show. A preset that gives none has its file's name without the extension.
    pub name: String,
    /// Where it is.
    pub location: PresetLocation,
    /// Which preset of the location it is, when the location holds several.
    pub key: Option<String>,
    /// The plugins it can be used with, the one you asked for among them. It is empty when the
    /// plugin's file gave the preset without saying which of its plugins it is for.
    pub plugins: Vec<PluginId>,
    /// Who made it.
    pub creators: Vec<String>,
    /// A description.
    pub description: Option<String>,
    /// What kind of sound it is, in the plugin's own words, such as `bass` or `pad`.
    pub features: Vec<String>,
    /// The name of the sound pack it belongs to.
    pub soundpack: Option<String>,
    /// It came with the plugin or with a sound pack.
    pub factory: bool,
    /// The user made it.
    pub user: bool,
    /// It is a demo, which may need something the user has not bought.
    pub demo: bool,
    /// The user marked it as a favourite.
    pub favorite: bool,
}

/// Something [`Scanner::presets`](crate::Scanner::presets) could not read.
///
/// # Examples
///
/// ```
/// use tutti_plugin_scan::Presets;
///
/// fn report(found: &Presets) {
///     for skipped in &found.skipped {
///         println!("{:?}: {}", skipped.location, skipped.reason);
///     }
/// }
/// # report(&Presets::default());
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedPreset {
    /// The file or folder, or the plugin itself. `None` when it is a part of the plugin that lists
    /// presets.
    pub location: Option<PresetLocation>,
    /// Why, as a message for people.
    pub reason: String,
}

/// A bound on [`Scanner::presets`](crate::Scanner::presets), set in [`Limits`](crate::Limits).
///
/// # Examples
///
/// ```
/// use tutti_plugin_scan::{PresetLimit, Presets};
///
/// fn is_complete(found: &Presets) -> bool {
///     found.limits_reached.is_empty()
/// }
///
/// fn too_many(found: &Presets) -> bool {
///     found.limits_reached.contains(&PresetLimit::Presets)
/// }
/// # assert!(is_complete(&Presets::default()) && !too_many(&Presets::default()));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum PresetLimit {
    /// [`max_preset_files`](crate::Limits::max_preset_files): there are more files to look at.
    Files,
    /// [`max_preset_depth`](crate::Limits::max_preset_depth): there are folders deeper than were
    /// searched.
    Depth,
    /// [`max_presets`](crate::Limits::max_presets): there are more presets.
    Presets,
    /// [`max_preset_bytes`](crate::Limits::max_preset_bytes): the text about the presets is larger.
    Bytes,
    /// [`timeout`](crate::Limits::timeout): the search of the VST 3 preset folders took longer.
    SearchTime,
}

/// Why [`Scanner::presets`](crate::Scanner::presets) has no list.
///
/// # Examples
///
/// ```
/// use tutti_plugin_scan::PresetsError;
/// use tutti_plugin_scan::tutti_plugin_db::FailureKind;
///
/// fn explain(error: &PresetsError) -> &str {
///     match error {
///         PresetsError::Failed { kind: FailureKind::Crashed(_), .. } => "the plugin crashed",
///         PresetsError::Failed { kind: FailureKind::TimedOut { .. }, .. } => "the plugin took too long",
///         PresetsError::Failed { kind: FailureKind::Refused, .. } => "the plugin said no",
///         PresetsError::Failed { .. } => "the plugin does not work",
///         _ => "try again",
///     }
/// }
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PresetsError {
    /// The plugin is to blame: it crashed, took too long, refused to start or does not work.
    Failed {
        /// What went wrong.
        kind: FailureKind,
        /// A message for people.
        message: Option<String>,
    },
    /// The plugin is not to blame: the scan was cancelled, or the process that was to ask it did
    /// not start, for example.
    NotScanned(NotScanned),
    /// A wait was refused, as the thread runs a plugin server of the app's
    /// ([`Reply`](crate::tutti_plugin_types::Reply#threads-that-never-block)): the list may still come.
    WouldBlock,
}

impl tutti_plugin_types::hosting::NoAnswer for PresetsError {
    fn no_answer() -> PresetsError {
        PresetsError::NotScanned(NotScanned(NotRecorded::ResultLost))
    }

    fn would_block() -> PresetsError {
        PresetsError::WouldBlock
    }
}

impl fmt::Display for PresetsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PresetsError::Failed {
                kind,
                message: Some(message),
            } => write!(f, "{kind}: {message}"),
            PresetsError::Failed { kind, .. } => kind.fmt(f),
            PresetsError::NotScanned(why) => why.fmt(f),
            PresetsError::WouldBlock => f.write_str(
                "presets: no wait on the thread that runs the in-app plugin server; await the \
                 reply or call `try_wait`",
            ),
        }
    }
}

impl Error for PresetsError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            PresetsError::NotScanned(why) => why.source(),
            PresetsError::Failed { .. } | PresetsError::WouldBlock => None,
        }
    }
}
