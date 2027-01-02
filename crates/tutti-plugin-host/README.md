# tutti-plugin-host

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-plugin/blob/main/Cargo.toml)
[![CI](https://github.com/tutti-audio/tutti-plugin/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-plugin/actions/workflows/ci.yml)

Runs audio plugins inside your app: instruments and effects in the CLAP and VST 3 formats, and
Audio Units on macOS.

With this crate you can:

- load a plugin, send it notes and get audio back
- read and change its parameters (its knobs and switches), and automate them
- save and restore its state, load presets and show its window
- use the same calls for every format

The plugins run in your app's own process, so a plugin that crashes takes your app with it. To
find installed plugins, or to run them in a separate process, use
[`tutti-plugin`](https://github.com/tutti-audio/tutti-plugin), which includes this crate as its
`in_process` module.

On macOS, `Plugin::load_in` asks for an Audio Unit to make its sound in another process. You
use it through the same calls as a unit in your process, from your main thread. Your app must
have its `NSApplication` before it opens the editor of such a unit: without one the open fails.

## Example

```toml
[dependencies]
tutti-plugin-host = { git = "https://github.com/tutti-audio/tutti-plugin", features = ["clap"] }
```

Ask an instrument with one stereo output for one block of audio:

```rust,no_run
use tutti_plugin_host::tutti_buffers::{ChannelCount, MaxBlock, PlanesMut};
use tutti_plugin_host::tutti_units::{SampleRate, Samples};
use tutti_plugin_host::{Host, Layout, MainThreadMarker, Output, Plugin, Process, Setup};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Plugins must be loaded on the main thread. The marker proves that this is it.
    let main_thread = MainThreadMarker::new().ok_or("not on the main thread")?;
    let host = Host::new("my app", "1.0");
    let mut plugin = Plugin::load("Synth.clap", &host, main_thread).try_wait()?;

    // Prepare it for 48 kHz and blocks of 512 samples.
    let block_size = Samples::new(512);
    let layout = Layout::default_for(&plugin.ports()?);
    let max_block = MaxBlock::new(block_size).ok_or("no room in a block")?;
    let setup = Setup::new(SampleRate::HZ_48000, max_block, layout);
    let mut output = Output::new(&setup.capacity);

    // The controller is for the main thread, the processor for the audio thread.
    let (controller, mut processor) = plugin.activate::<f32>(setup)?;

    let mut samples = [0.0; 2 * 512];
    let stereo = PlanesMut::new(&mut samples, ChannelCount::STEREO)?;
    processor.process(Process::new(block_size).audio_out(&mut [stereo]), &mut output)?;

    controller.close(processor)?;
    Ok(())
}
```

`cargo doc --open -p tutti-plugin-host --features clap` lists everything you can do with a
plugin, and in the `limits` module what you cannot.

## Features

Turn on the formats you want. None is on by default, and you need at least one.

- `clap` and `vst3`: CLAP and VST 3 plugins.
- `au`: Audio Units, on macOS. It does nothing elsewhere.
- `ara`: Audio Random Access, for plugins such as pitch editors that read a whole recording. It
  needs a format feature too.
- `serde`: lets you save a plugin's state and the other plain types, in any format you like.

The minimum Rust version is 1.100.

## License

MIT or Apache-2.0, at your option.
