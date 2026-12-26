# tutti-plugin-ump

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-plugin/blob/main/Cargo.toml)
[![CI](https://github.com/tutti-audio/tutti-plugin/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-plugin/actions/workflows/ci.yml)

Sends the notes and knob moves of a MIDI 2.0 device to an audio plugin, and turns what the plugin
sends back into MIDI 2.0 again.

- Gives every note its own id, so that a bend or a pressure can reach one note of a chord.
- Turns MIDI 2.0's per-note controls into the plugin's note expressions.
- Accepts MIDI 1.0 messages too, if they are in the MIDI 2.0 packet format.
- Never allocates after it is created, so you can use it on the audio thread.

A *plugin* is an instrument or effect that your app loads, and a *host* is the app that loads it.
This crate only translates messages. [`tutti-plugin`](https://github.com/tutti-audio/tutti-plugin)
loads and runs plugins.

## Example

```toml
[dependencies]
tutti-plugin-ump = { git = "https://github.com/tutti-audio/tutti-plugin" }
```

Press middle C on a MIDI 2.0 keyboard and read the event a plugin is given:

```rust
use tutti_plugin_ump::Converter;
use tutti_plugin_ump::tutti_midi1::MidiChannel;
use tutti_plugin_ump::tutti_midi1::channel_voice::NoteNumber;
use tutti_plugin_ump::tutti_plugin_types::Event;
use tutti_plugin_ump::tutti_ump::function_block::GroupsSpanned;
use tutti_plugin_ump::tutti_ump::midi2::{ChannelVoice, Velocity};
use tutti_plugin_ump::tutti_ump::{Address, Group, Message, Ump};
use tutti_plugin_ump::tutti_units::Semitones;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // One group of 16 channels. A full per-note bend moves a note by 48 semitones.
    let mut converter = Converter::new(GroupsSpanned::MIN, Semitones::new(48.0));

    let address = Address {
        group: Group::MIN,
        channel: MidiChannel::new(0).ok_or("no such channel")?,
    };
    let middle_c = NoteNumber::new(60).ok_or("no such key")?;
    let voice = ChannelVoice::note_on(middle_c, Velocity::MAX);
    let packet = Ump::from(Message::midi2(address, voice));

    // `0` is the plugin's event input port.
    for event in converter.convert(0, packet) {
        if let Event::NoteOn { key, id, .. } = event {
            println!("key {} starts, as note {id:?}", key.get());
        }
    }
    Ok(())
}
```

`cargo doc --open -p tutti-plugin-ump` has the rest, with a table of what each message becomes.

The minimum Rust version is 1.100.

## License

MIT or Apache-2.0, at your option.
