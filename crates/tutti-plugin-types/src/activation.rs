use tutti_units::{Latency, Tail};

use crate::{Layout, LayoutError, Ports};

/// What a plugin reports at its last activation or restart.
///
/// The latency, the tail ceiling, the ports and the granted layout change only at a (re)activation. The latency is
/// additive: a pipelined proxy reports the plugin's latency plus one block through [`Latency::checked_add`].
///
/// ```
/// use tutti_plugin_types::{Activation, Layout, Ports};
/// use tutti_units::{Latency, Samples, Tail};
///
/// let ports = Ports::default();
/// let layout = Layout::default_for(&ports);
/// let a = Activation::new(Latency::new(Samples::new(64)).unwrap(), Tail::None, ports, layout).unwrap();
/// let block = Latency::new(Samples::new(512)).unwrap();
/// assert_eq!(a.latency().checked_add(block).unwrap().get(), Samples::new(576));
/// ```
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
    /// An activation report.
    ///
    /// # Errors
    ///
    /// A [`LayoutError`] if `layout` is not one entry per audio port of `ports`.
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

    /// The processing latency, in frames.
    #[must_use]
    pub fn latency(&self) -> Latency {
        self.latency
    }

    /// The tail ceiling: how long the plugin can ring on after its input stops.
    #[must_use]
    pub fn tail(&self) -> Tail {
        self.tail
    }

    /// The ports the plugin declares.
    #[must_use]
    pub fn ports(&self) -> &Ports {
        &self.ports
    }

    /// The layout the plugin granted.
    #[must_use]
    pub fn layout(&self) -> &Layout {
        &self.layout
    }
}
