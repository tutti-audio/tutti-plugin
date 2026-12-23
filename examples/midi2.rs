//! What a plugin is given for MIDI 2.0 messages: a note with a per-note pitch bend.

use std::error::Error;

use tutti_plugin::ump::Converter;
use tutti_plugin::ump::tutti_ump::Ump;
use tutti_plugin::ump::tutti_ump::function_block::GroupsSpanned;
use tutti_plugin::units::Semitones;

fn main() -> Result<(), Box<dyn Error>> {
    let one_group = GroupsSpanned::new(1).ok_or("a count of groups")?;
    let mut converter = Converter::new(one_group, Semitones::new(48.0));
    // As a MIDI 2.0 port gives them: note on, key 60; per-note pitch bend, half way up; note off.
    for words in [
        [0x4090_3C00, 0xC000_0000],
        [0x4060_3C00, 0xC000_0000],
        [0x4080_3C00, 0],
    ] {
        for event in converter.convert(0, Ump::from_words(&words)?) {
            // In an audio callback: `processor.push_event(Timed::new(at, *event))?`.
            println!("{event:?}");
        }
    }
    Ok(())
}
