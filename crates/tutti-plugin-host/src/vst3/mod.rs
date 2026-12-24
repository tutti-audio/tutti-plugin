//! VST 3: the load of a plugin and what it declares before activation, through `tutti-vst3`.

mod activate;
#[cfg(feature = "ara")]
mod ara;
mod automation;
mod closed;
mod control_pages;
mod edits;
pub(crate) mod error_map;
mod events_in;
mod events_out;
mod expression;
mod gui;
mod layout;
mod load;
mod menu;
mod midi_mapping;
mod note_names;
mod notices;
mod param_io;
mod params;
mod plugin;
mod ports;
mod presets;
mod process;
mod programs;
mod run_loop;
mod state;
mod track;
mod transport;

pub(crate) use closed::closed_answer;
pub(crate) use gui::Requests;
pub(crate) use load::load;
