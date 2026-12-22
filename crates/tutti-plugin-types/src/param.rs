use std::fmt;

use tutti_param::{ParamId, ParamRange};

use crate::{Error, ParamFlags};

/// Why a [`ParamInfo`] could not be made.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum ParamInfoError {
    /// The default is NaN or outside the range.
    DefaultOutOfRange {
        /// The default given.
        default: f64,
        /// The range it had to lie in.
        range: ParamRange,
    },
}

impl fmt::Display for ParamInfoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DefaultOutOfRange { default, range } => write!(
                f,
                "the default {default} is not in the range {}..={}",
                range.start(),
                range.end()
            ),
        }
    }
}

impl std::error::Error for ParamInfoError {}

/// What a plugin tells about one of its parameters, read once when the plugin is inspected.
///
/// The `range` and the `default` are in the plugin's own unit (dB, Hz, an index): a plain value is a bare `f64`
/// that crosses to and from a [`Normalized`](tutti_param::tutti_units::Normalized) only through the range's
/// [`normalize`](ParamRange::normalize) and [`unnormalize`](ParamRange::unnormalize). The `default` lies in the
/// `range`, which [`new`](Self::new) checks; with the `serde` feature a value reads back through it.
///
/// ```
/// use tutti_param::{ParamId, ParamRange};
/// use tutti_plugin_types::{ParamFlags, ParamInfo};
///
/// let gain = ParamInfo::new(
///     ParamId::new(7),
///     "Gain".to_owned(),
///     vec!["Output".to_owned()],
///     ParamRange::new(-12.0..=0.0).unwrap(),
///     -6.0,
///     ParamFlags::AUTOMATABLE,
/// )
/// .unwrap();
/// assert_eq!(gain.default(), -6.0);
/// assert_eq!(gain.group(), ["Output"]);
/// ```
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(into = "Parts"))]
pub struct ParamInfo {
    id: ParamId,
    name: String,
    group: Vec<String>,
    range: ParamRange,
    default: f64,
    flags: ParamFlags,
}

/// The serde form of a [`ParamInfo`], read back through [`ParamInfo::new`].
#[cfg(feature = "serde")]
#[derive(serde::Serialize, serde::Deserialize)]
struct Parts {
    id: ParamId,
    name: String,
    group: Vec<String>,
    range: ParamRange,
    default: f64,
    flags: ParamFlags,
}

#[cfg(feature = "serde")]
impl From<ParamInfo> for Parts {
    fn from(p: ParamInfo) -> Self {
        Parts {
            id: p.id,
            name: p.name,
            group: p.group,
            range: p.range,
            default: p.default,
            flags: p.flags,
        }
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for ParamInfo {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let p = <Parts as serde::Deserialize>::deserialize(deserializer)?;
        Self::new(p.id, p.name, p.group, p.range, p.default, p.flags)
            .map_err(serde::de::Error::custom)
    }
}

impl ParamInfo {
    /// Describes a parameter. `group` is the chain of group names from the outermost to the innermost, empty for a
    /// parameter in none.
    ///
    /// # Errors
    ///
    /// Returns [`ParamInfoError::DefaultOutOfRange`] if `default` is NaN or not in `range`.
    pub fn new(
        id: ParamId,
        name: String,
        group: Vec<String>,
        range: ParamRange,
        default: f64,
        flags: ParamFlags,
    ) -> Result<Self, ParamInfoError> {
        if !range.contains(default) {
            return Err(ParamInfoError::DefaultOutOfRange { default, range });
        }
        Ok(Self {
            id,
            name,
            group,
            range,
            default,
            flags,
        })
    }

    /// Returns the id the plugin gave the parameter.
    #[must_use]
    pub fn id(&self) -> ParamId {
        self.id
    }

    /// Returns the parameter's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the chain of group names the parameter sits in, outermost first; empty for none.
    #[must_use]
    pub fn group(&self) -> &[String] {
        &self.group
    }

    /// Returns the range of the plain values.
    #[must_use]
    pub fn range(&self) -> ParamRange {
        self.range
    }

    /// Returns the plain value the parameter has when the plugin is new; it lies in [`range`](Self::range).
    #[must_use]
    pub fn default(&self) -> f64 {
        self.default
    }

    /// Returns the flags.
    #[must_use]
    pub fn flags(&self) -> ParamFlags {
        self.flags
    }
}

/// What [`Plugin::params`](https://docs.rs/tutti-plugin-host) answers: the parameters that could be read and the ones
/// that could not, each in the plugin's order.
#[derive(Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Params {
    /// The parameters that were read.
    pub params: Vec<ParamInfo>,
    /// The parameters that were skipped. Empty for a plugin whose every parameter was read.
    pub skipped: Vec<SkippedParam>,
}

/// A parameter a plugin declares and the host could not read.
#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SkippedParam {
    /// The parameter's position in the plugin's own list.
    pub index: usize,
    /// Why it could not be read; its [`source`](std::error::Error::source) is the cause when there is one.
    pub error: Error,
}
