//! CLAP: the load of a plugin and what it declares before activation, through `tutti-clap`.

mod activate;
#[cfg(feature = "ara")]
mod ara;
mod automation;
mod closed;
mod control_pages;
mod edits;
mod error_map;
mod events;
mod events_in;
mod events_out;
mod expression;
mod gui;
mod layout;
mod load;
mod menu;
mod note_names;
mod notices;
mod param_io;
mod params;
mod plugin;
mod port_configs;
mod ports;
mod presets;
mod process;
mod run_loop;
mod state;
mod track;
mod transport;

pub(crate) use closed::closed_answer;
pub(crate) use gui::Requests;
pub(crate) use load::load;
