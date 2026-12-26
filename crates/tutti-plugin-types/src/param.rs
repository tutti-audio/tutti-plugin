use std::fmt;

use tutti_param::{ParamId, ParamRange};

use crate::ParamFlags;

/// Why a [`ParamInfo`] could not be created.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum ParamInfoError {
    /// The default value is NaN or outside the range.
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

/// What a plugin says about one of its parameters: its name, range and default value.
///
/// The range and the default are on the plugin's own scale, such as decibels or hertz. The values
/// you set and read go from 0 to 1 instead. To convert between the two, use `Controller::to_plain`
/// and `Controller::to_normalized`. Do not calculate it from the range: that is right for CLAP
/// plugins but not for VST 3 ones.
///
/// # Examples
///
/// ```
/// use tutti_param::{ParamId, ParamRange};
/// use tutti_plugin_types::{ParamFlags, ParamInfo};
///
/// let gain = ParamInfo::new(
///     ParamId::new(7),
///     "Gain",
///     vec!["Output".to_owned()],
///     ParamRange::new(-12.0..=0.0).unwrap(),
///     -6.0,
///     ParamFlags::AUTOMATABLE,
/// )
/// .unwrap();
/// assert_eq!(gain.name(), "Gain");
/// assert_eq!(gain.default_value(), -6.0);
/// ```
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(into = "Parts"))]
pub struct ParamInfo {
    id: ParamId,
    name: String,
    group: Vec<String>,
    range: ParamRange,
    default_value: f64,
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
    default_value: f64,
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
            default_value: p.default_value,
            flags: p.flags,
        }
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for ParamInfo {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let p = <Parts as serde::Deserialize>::deserialize(deserializer)?;
        Self::new(p.id, p.name, p.group, p.range, p.default_value, p.flags)
            .map_err(serde::de::Error::custom)
    }
}

impl ParamInfo {
    /// Creates the description of a parameter. A host does this; your app only reads it.
    ///
    /// `group` is the names of the groups the parameter is in, starting with the outermost. It is
    /// empty if there are none.
    ///
    /// # Errors
    ///
    /// [`ParamInfoError::DefaultOutOfRange`] if `default_value` is NaN or outside `range`.
    pub fn new(
        id: ParamId,
        name: impl Into<String>,
        group: Vec<String>,
        range: ParamRange,
        default_value: f64,
        flags: ParamFlags,
    ) -> Result<Self, ParamInfoError> {
        if !range.contains(default_value) {
            return Err(ParamInfoError::DefaultOutOfRange {
                default: default_value,
                range,
            });
        }
        Ok(Self {
            id,
            name: name.into(),
            group,
            range,
            default_value,
            flags,
        })
    }

    /// Returns the parameter's id. Use it to refer to the parameter.
    #[must_use]
    pub fn id(&self) -> ParamId {
        self.id
    }

    /// Returns the parameter's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the names of the groups the parameter is in, starting with the outermost.
    #[must_use]
    pub fn group(&self) -> &[String] {
        &self.group
    }

    /// Returns the range on the plugin's own scale.
    #[must_use]
    pub fn range(&self) -> ParamRange {
        self.range
    }

    /// Returns the default value on the plugin's own scale.
    #[must_use]
    pub fn default_value(&self) -> f64 {
        self.default_value
    }

    /// Returns what kind of parameter this is.
    #[must_use]
    pub fn flags(&self) -> ParamFlags {
        self.flags
    }
}
