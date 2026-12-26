# tutti-plugin-types

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-plugin/blob/main/Cargo.toml)
[![CI](https://github.com/tutti-audio/tutti-plugin/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-plugin/actions/workflows/ci.yml)

The words your app and an audio plugin use to talk to each other: notes, knobs, ports, settings,
saved state and errors.

A *plugin* is an instrument or effect that your app loads, and a *host* is the app that loads it.
This crate only describes what the two exchange, for CLAP, VST 3 and Audio Units. It loads
nothing and starts no thread or process.

- Describe a plugin's audio and event ports, and choose which to use.
- Give it notes, note expressions and MIDI, and read what it sends back.
- Read its parameters (its knobs and switches), and keep its saved state.
- Save and load these with the `serde` feature.

To load and run plugins, use [`tutti-plugin`](https://github.com/tutti-audio/tutti-plugin), which
includes this crate.

## Example

```toml
[dependencies]
tutti-plugin-types = { git = "https://github.com/tutti-audio/tutti-plugin" }
```

Set up a plugin with one stereo output to play at 48 kHz:

```rust
use tutti_plugin_types::tutti_buffers::{ChannelMap, MaxBlock};
use tutti_plugin_types::tutti_units::{SampleRate, Samples};
use tutti_plugin_types::{AudioPort, Layout, PortRole, Ports, Setup};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // A host reads this from the plugin.
    let ports = Ports {
        audio_outputs: vec![AudioPort {
            name: "Output".to_owned(),
            role: PortRole::Main,
            channels: ChannelMap::STEREO,
            default_active: true,
        }],
        ..Ports::default()
    };

    // Use the ports the plugin has on by default, in blocks of up to 512 samples.
    let max_block = MaxBlock::new(Samples::new(512)).ok_or("no room in a block")?;
    let setup = Setup::new(SampleRate::HZ_48000, max_block, Layout::default_for(&ports));

    println!("{:?}", setup.layout.outputs());
    Ok(())
}
```

`cargo doc --open -p tutti-plugin-types` lists every type by what you use it for.

The minimum Rust version is 1.100.

## License

MIT or Apache-2.0, at your option.
