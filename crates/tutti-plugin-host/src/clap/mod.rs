//! CLAP: the load of a plugin and what it declares before activation, through `tutti-clap`.

mod activate;
mod load;
mod params;
mod ports;

pub(crate) use activate::{activate, close, deactivate};
pub(crate) use load::load;
pub(crate) use params::params;
pub(crate) use ports::ports;
