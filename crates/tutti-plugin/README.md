# tutti-plugin

Hosts CLAP and VST 3 plugins: finds the machine's plugins, runs them in the app's process or in a server process, plays
them and shows their windows. It is the one crate of this repository an app depends on.

```rust,no_run
use tutti_plugin::in_process::Plugin;
use tutti_plugin::{Host, Layout, MainThreadMarker};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let main = MainThreadMarker::new().ok_or("not the main thread")?;
let mut plugin = Plugin::load("Dexed.clap", &Host::new("my app", "1.0"), main)?;
let layout = Layout::default_for(&plugin.ports()?);
# let _ = layout;
# Ok(()) }
```

| Module | What it does | Example |
|---|---|---|
| `in_process` | runs a plugin in the app's own process | `play`, `window` |
| `server` | runs plugins in another process, so that a crash does not take the app with it | `play_in_server` |
| `scan` | finds the machine's plugins and keeps a database of them | `scan` |
| `ump` | MIDI 2.0 messages to plugin events and back | `midi2` |

```bash
cargo run -p tutti-plugin --example play -- Dexed.clap
cargo run -p tutti-plugin --example scan --features serde -- /tmp/scan-state
```

A server and a scan run plugins in child processes. The app is its own child program: `ChildProgram::init()`, called
first in `main`, does the child's work in a child and returns in the app.

Features: `clap` and `vst3` (both on by default, at least one is required), `ara` (Audio Random Access) and `serde` (for
the database and a plugin's state).

Loading a plugin runs its code, and a server is not a sandbox: it has the user's rights.

## Licence

MIT or Apache-2.0, at your option.
