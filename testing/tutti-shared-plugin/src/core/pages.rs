//! The plugin's pages for a hardware controller, the same in every format.

use super::spec::{GAIN, MODE, TONE};

/// A page: its id (CLAP), its section (CLAP), its name, whether it is for the preset (CLAP), and its first knobs.
pub(crate) struct Page {
    pub(crate) id: u32,
    pub(crate) section: &'static str,
    pub(crate) name: &'static str,
    pub(crate) is_for_preset: bool,
    pub(crate) knobs: &'static [Option<u32>],
}

pub(crate) const PAGES: [Page; 2] = [
    Page {
        id: 7,
        section: "Main",
        name: "Levels & Tone",
        is_for_preset: false,
        knobs: &[Some(GAIN), None, Some(TONE)],
    },
    Page {
        id: 9,
        section: "Voices",
        name: "Modes",
        is_for_preset: true,
        knobs: &[Some(MODE)],
    },
];
