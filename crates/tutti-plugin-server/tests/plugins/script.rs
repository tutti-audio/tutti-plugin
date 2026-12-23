//! The test plugin is configured only through its state and read back through the state it saves.

use tutti_plugin_client::{Plugin, State, StatePurpose};
use tutti_shared_plugin::transcript::{self, Saved};

use crate::support::get;

/// The state that gives the test plugin the script word `word` and the parameter values `values`.
pub(crate) fn state(word: u32, values: [f64; 6]) -> State {
    State::new(transcript::encode(&Saved {
        word,
        values,
        ..Saved::default()
    }))
}

/// Values no parameter has by default, `Script` apart.
pub(crate) const VALUES: [f64; 6] = [0.25, 1.0, 0.0, 0.5, 0.0, 0.75];

/// The state that makes the test plugin tell its host `trigger`.
pub(crate) fn telling(trigger: u8) -> State {
    let mut values = VALUES;
    values[4] = f64::from(trigger) / 255.0;
    state(0, values)
}

/// The record of what the host did that the test plugin saves.
pub(crate) fn saved(plugin: &mut Plugin) -> Saved {
    let state = get(plugin.save(StatePurpose::Project));
    transcript::parse(&state.component).expect("the test plugin saves a transcript")
}
