//! What the plugin names its notes.

/// The key of the first named note.
pub(crate) const KICK: i16 = 36;
pub(crate) const SNARE: i16 = 38;
/// A key VST 3's root unit names, and one its unit of two programs does.
pub(crate) const MIDDLE: i16 = 60;
pub(crate) const TOM: i16 = 40;

/// What [`TOM`] is called in each of the first two programs of that unit.
pub(crate) const TOMS: [&str; 2] = ["Tom", "Conga"];

/// What the programs of that unit are called, once it has one for each step of `Mode`.
pub(crate) const PROGRAM_NAMES: [&str; 4] = ["Toms", "Congas", "Bongos", "Timbales"];

/// What [`KICK`] is called: another name once the plugin has said its names changed.
pub(crate) fn kick(trigger: u8) -> &'static str {
    if trigger == super::trigger::PITCH_NAMES {
        "Kick 2"
    } else {
        "Kick"
    }
}
