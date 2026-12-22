//! CLAP: the load of a plugin and what it declares before activation, through `tutti-clap`.

mod activate;
mod edits;
mod events_in;
mod events_out;
mod expression;
mod gui;
mod layout;
mod load;
mod notices;
mod param_io;
mod params;
mod ports;
mod process;
mod run_loop;
mod state;
mod transport;

pub(crate) use activate::activate;
pub(crate) use gui::Requests;
pub(crate) use layout::request_layout;
pub(crate) use load::load;
pub(crate) use notices::take_levels;
pub(crate) use params::params;
pub(crate) use ports::ports;
pub(crate) use state::{check as check_state, load as load_state, save as save_state};
