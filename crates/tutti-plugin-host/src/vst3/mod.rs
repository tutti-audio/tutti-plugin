//! VST 3: the load of a plugin and what it declares before activation, through `tutti-vst3`.

mod activate;
mod load;
mod params;
mod ports;
mod speakers;
mod units;

pub(crate) use activate::{activate, close, deactivate};
pub(crate) use load::load;
pub(crate) use params::params;
pub(crate) use ports::ports;
