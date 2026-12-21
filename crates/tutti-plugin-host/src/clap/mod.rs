//! CLAP: the load of a plugin and what it declares before activation, through `tutti-clap`.

mod load;
mod ports;

pub(crate) use load::load;
pub(crate) use ports::ports;
