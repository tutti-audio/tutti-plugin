# tutti-plugin

Runs audio plugins in your app. It supports CLAP, VST 3 and, on macOS, Audio Units.

With this crate you can:

- find the plugins installed on the computer, and the presets installed for each
- load a plugin, send it notes and get audio back
- show the plugin's own window
- run plugins in a separate process, so that a crash does not take your app with it

## Example

Ask an instrument with one stereo output for one block of audio:

```rust,no_run
use tutti_plugin::buffers::{ChannelCount, MaxBlock, PlanesMut};
use tutti_plugin::in_process::Plugin;
use tutti_plugin::units::{SampleRate, Samples};
use tutti_plugin::{Host, Layout, MainThreadMarker, Output, Process, Setup};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Plugins must be loaded on the main thread. The marker proves that this is it.
    let main_thread = MainThreadMarker::new().ok_or("not on the main thread")?;
    let mut plugin = Plugin::load("Synth.clap", &Host::new("my app", "1.0"), main_thread).try_recv()?;

    // Prepare it for 48 kHz and blocks of 512 samples.
    let block_size = Samples::new(512);
    let layout = Layout::default_for(&plugin.ports()?);
    let setup = Setup::new(SampleRate::HZ_48000, MaxBlock::new(block_size).unwrap(), layout);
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

The [`examples`](examples) folder has complete programs:

| Example | What it does | Run it |
|---|---|---|
| [`play`](examples/play.rs) | plays a note on an instrument | `cargo run --example play -- Synth.clap` |
| [`play_in_server`](examples/play_in_server.rs) | the same, with the plugin in another process | `cargo run --example play_in_server -- Synth.clap` |
| [`window`](examples/window.rs) | shows a plugin's window | `cargo run --example window -- Synth.clap` |
| [`scan`](examples/scan.rs) | lists the installed plugins | `cargo run --example scan --features serde -- scan-state` |
| [`midi2`](examples/midi2.rs) | turns MIDI 2.0 messages into plugin events | `cargo run --example midi2` |

## Finding plugins

```rust,no_run
use tutti_plugin::ChildProgram;
use tutti_plugin::scan::{Database, Scanner};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Must come first in `main`.
    let program = ChildProgram::init()?;

    let mut database = Database::new();
    let scanner = Scanner::new(program, "scan-state")?.with_standard_folders();
    for step in scanner.scan(&mut database) {
        println!("{step:?}");
    }
    for found in database.plugins() {
        println!("{}", found.plugin.name);
    }
    Ok(())
}
```

To find out what is in a plugin file, it has to be opened, and a broken plugin can crash or hang. The scanner therefore
opens each file in a separate process, with a time limit. If you save the database, the next scan is much
faster, because it leaves out nearly all files that have not changed.

## Listing a plugin's presets

```rust,no_run
use tutti_plugin::scan::{Database, Scanner};
use tutti_plugin::{ChildProgram, PluginId};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Must come first in `main`.
    let program = ChildProgram::init()?;

    let mut database = Database::new();
    let scanner = Scanner::new(program, "scan-state")?.with_standard_folders();
    scanner.scan(&mut database).for_each(drop);

    let id: PluginId = "clap:com.example.synth".parse()?;
    let synth = database.preferred(&id).ok_or("not installed")?;
    for preset in scanner.presets(&synth)?.presets {
        println!("{} at {:?}", preset.name, preset.location);
    }
    Ok(())
}
```

To load a preset of a CLAP plugin or an Audio Unit, pass its `location` and `key` to the plugin's `load_preset`. A VST 3 preset is a `.vstpreset`
file: read its state with `vstpreset::read` and restore it.

## Running plugins in another process

Scans and servers start another process. You do not have to ship a second program for it: `ChildProgram::init()` lets
your app start itself again. Call it first in `main`. In the second process it does the work and never returns.

If a plugin crashes there, your app gets an error and keeps running. This does not protect you from malicious plugins:
the other process has all the rights of your user.

## Features

- `clap` and `vst3` (both on by default): the plugin formats. You need at least one.
- `au`: Audio Units, versions 2 and 3, on macOS. You need `clap` or `vst3` with it. An Audio Unit has no file: you load
  it by its id, such as `au:aufx/dely/appl`, which a scan lists.
- `ara`: Audio Random Access, for plugins such as pitch editors that read a whole recording.
- `serde`: lets you save the plugin database and a plugin's state, in any format you like.
- `rtkit` (on by default): on Linux, a plugin server that the system refuses real-time priority asks the RealtimeKit
  service for it. The crate's docs say on what terms.

The minimum Rust version is in `Cargo.toml` (`rust-version`).

## The crates

Your app needs only `tutti-plugin`. It is made of smaller crates, which are in this repository too:

| Crate | What it does |
|---|---|
| [`tutti-plugin-host`](crates/tutti-plugin-host) | runs plugins in your app's process |
| [`tutti-plugin-client`](crates/tutti-plugin-client) | runs plugins in a server process: the app's side |
| [`tutti-plugin-server`](crates/tutti-plugin-server) | runs plugins in a server process: the server's side |
| [`tutti-plugin-wire`](crates/tutti-plugin-wire) | the messages between the client and the server |
| [`tutti-plugin-scan`](crates/tutti-plugin-scan) | finds the installed plugins and their presets, running plugin code in a separate process |
| [`tutti-plugin-db`](crates/tutti-plugin-db) | the plugin database |
| [`tutti-plugin-ump`](crates/tutti-plugin-ump) | converts between MIDI 2.0 messages and plugin events |
| [`tutti-plugin-types`](crates/tutti-plugin-types) | events, parameters, ports and other types the crates share |
| [`tutti-plugin-child`](crates/tutti-plugin-child) | a few Windows calls for child processes |

The bindings to [CLAP](https://github.com/free-audio/clap), VST® 3 and Audio Units are in
[tutti-plugin-formats](https://github.com/tutti-audio/tutti-plugin-formats).

## Testing

```bash
cargo build -p tutti-clap-test-plugin -p tutti-vst3-test-plugin --all-targets   # the libraries `describe`'s tests open
cargo build -p tutti-fault-plugin                                                # the library the scanner's and server's tests open
cargo build -p tutti-shared-plugin                                               # the library the scanner's and server's tests open
cargo build -p tutti-ara-test-shell --lib --examples                             # the ARA plugin the contract's ARA tests open, and on macOS its server
cargo nextest run --workspace --all-features   # not `cargo test`: nextest isolates each test
cargo test --workspace --all-features --doc    # nextest does not run doctests
```

A missing plugin library fails the tests; it never skips them. Run the same with and without `--all-features`, and with
`--features clap` and `--features vst3` alone. [`ci.yml`](.github/workflows/ci.yml) has the full list CI
runs.

## Status

Under construction.

## Trademarks

VST is a registered trademark of Steinberg Media Technologies GmbH.

## Licence

MIT or Apache-2.0, at your option.
