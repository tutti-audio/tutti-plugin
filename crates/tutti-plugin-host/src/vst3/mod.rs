//! VST 3: the load of a plugin and what it declares before activation, through `tutti-vst3`.

mod load;
mod ports;
mod speakers;

pub(crate) use load::load;
pub(crate) use ports::ports;
