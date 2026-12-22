//! VST 3: the load of a plugin and what it declares before activation, through `tutti-vst3`.

mod activate;
mod layout;
mod load;
mod params;
mod ports;
mod speakers;
mod units;

pub(crate) use activate::{activate, close, deactivate};
pub(crate) use layout::request_layout;
pub(crate) use load::load;
pub(crate) use params::params;
pub(crate) use ports::ports;
