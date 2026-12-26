use tutti_units::{Latency, Tail};

use crate::{Layout, LayoutError, Ports};

/// What a plugin reported when it was activated: its latency, its tail, its ports and the channels
/// it uses.
///
/// These only change when the plugin is activated again.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(into = "Parts"))]
pub struct Activation {
    latency: Latency,
    tail: Tail,
    ports: Ports,
    layout: Layout,
}

/// The serde form of an [`Activation`], read back through [`Activation::new`].
#[cfg(feature = "serde")]
#[derive(serde::Serialize, serde::Deserialize)]
struct Parts {
    latency: Latency,
    tail: Tail,
    ports: Ports,
    layout: Layout,
}

#[cfg(feature = "serde")]
impl From<Activation> for Parts {
    fn from(a: Activation) -> Self {
        Self {
            latency: a.latency,
            tail: a.tail,
            ports: a.ports,
            layout: a.layout,
        }
    }
}

#[cfg(feature = "serde")]
impl TryFrom<Parts> for Activation {
    type Error = LayoutError;

    fn try_from(p: Parts) -> Result<Self, LayoutError> {
        Self::new(p.latency, p.tail, p.ports, p.layout)
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Activation {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::try_from(Parts::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

impl Activation {
    /// Creates a report. A host does this; your app only reads it.
    ///
    /// # Errors
    ///
    /// A [`LayoutError`] if `layout` does not have one entry for each audio port in `ports`.
    pub fn new(
        latency: Latency,
        tail: Tail,
        ports: Ports,
        layout: Layout,
    ) -> Result<Self, LayoutError> {
        layout.check(&ports)?;
        Ok(Self {
            latency,
            tail,
            ports,
            layout,
        })
    }

    /// Returns the plugin's latency: how many samples late its audio comes out.
    ///
    /// Delay your other tracks by this much to keep them in time.
    #[must_use]
    pub fn latency(&self) -> Latency {
        self.latency
    }

    /// Returns how long the plugin may still make sound after its input has stopped, such as a
    /// reverb.
    #[must_use]
    pub fn tail(&self) -> Tail {
        self.tail
    }

    /// Returns the plugin's ports.
    #[must_use]
    pub fn ports(&self) -> &Ports {
        &self.ports
    }

    /// Returns which ports are active, and with which channels.
    #[must_use]
    pub fn layout(&self) -> &Layout {
        &self.layout
    }
}
