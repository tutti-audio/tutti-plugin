# tutti-plugin-client

Runs audio plugins in a second process, so that a plugin that crashes or hangs does not take your
app with it. It works with CLAP, VST 3 and, on macOS, Audio Units.

With it you can:

- load a plugin in the second process, play it and change its parameters
- save and restore its state
- follow what it says by itself, as one stream: what its user does in its window, what it needs of
  you, and that it crashed or hung
- show its window, on its own or inside yours (on Windows and X11, and on macOS for Audio Units with the server
  inside your app)

Most apps use this through [`tutti-plugin`](../tutti-plugin), as its `server` module. It also turns
your own app into the program the second process runs.

This protects your app from crashes, not from malicious plugins: the second process has all the
rights of your user.

## Example

```rust,no_run
use std::time::Duration;

use tutti_plugin_client::{Host, Server, Timeouts};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let timeout = Duration::from_secs(10);
    // A program that calls `tutti_plugin_server::run`.
    let server = Server::spawn("tutti-plugin-server", Timeouts::new().with_spawn(timeout)).wait()?;

    let host = Host::new("my app", "1.0");
    let (mut plugin, _reports) = server.load("Synth.clap", &host).wait_timeout(timeout)?;
    let ports = plugin.ports().wait_timeout(timeout)?;
    println!("{} audio outputs", ports.audio_outputs.len());

    plugin.close().wait_timeout(timeout)?;
    Ok(())
}
```

`load` does the first three of these in one reply: it starts a server, loads a plugin in it and
asks for its ports.

The crate documentation (`cargo doc --open -p tutti-plugin-client`) goes on to playing audio.

## Features

`ara` (off by default): ARA, for plugins such as pitch editors that read a whole recording.

## License

MIT or Apache-2.0, at your option.
