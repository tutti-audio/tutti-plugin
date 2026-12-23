# tutti-plugin

Hosts CLAP and VST 3 plugins: finds the machine's plugins, runs them in the app's process or in a server process, plays
them and shows their windows.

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
cargo run --example play -- Dexed.clap
cargo run --example scan --features serde -- /tmp/scan-state
```

A server and a scan run plugins in child processes. The app is its own child program: `ChildProgram::init()`, called
first in `main`, does the child's work in a child and returns in the app.

Features: `clap` and `vst3` (both on by default, at least one is required), `ara` (Audio Random Access) and `serde` (for
the database and a plugin's state).

A server is not a sandbox: it has the user's rights.

## Scanning

Loading a plugin runs its code, which may crash or hang, so a scan opens each file in a child process, under a time
limit. A crash seen once is a suspect and is opened again alone before a plugin is blamed, and a file that did not
change is not opened again. The app owns the database and the thread, and saves after each step:

```rust,ignore
let program = ChildProgram::init()?; // first in `main`
let mut scan = Scanner::new(program, state_folder)?.with_standard_folders().scan(&mut database);
while let Some(step) = scan.next() {
    save(scan.database())?;
}
```

The `scan` example is the whole program. The crates save no file and pick no format: the app does, with the `serde`
feature. The minimum Rust version is in `Cargo.toml` (`rust-version`).

## The crates

`tutti-plugin` is the root of this repository, and the one crate an app depends on. It is made of the crates below, over
the format bindings in [tutti-plugin-formats](https://github.com/tutti-audio/tutti-plugin-formats) (`tutti-clap`, `tutti-vst3`):
[CLAP](https://github.com/free-audio/clap) and VST® 3.

| Crate | What it is |
|---|---|
| [`tutti-plugin-db`](crates/tutti-plugin-db) | The plugin database: plain records of plugin files, what each holds, and what failed. Pure data, `serde` behind a feature. |
| [`tutti-plugin-types`](crates/tutti-plugin-types) | The values a plugin host takes and gives: events, expressions, parameters, ports, layouts, errors. `serde` behind a feature. |
| [`tutti-plugin-host`](crates/tutti-plugin-host) | Hosting a CLAP or VST 3 plugin in process: audio, events, parameters, state, the editor, and ARA behind a feature. |
| [`tutti-plugin-ump`](crates/tutti-plugin-ump) | Universal MIDI Packets (MIDI 2.0 and 1.0) to a plugin's events, one note id per note, and a plugin's events back. |
| [`tutti-plugin-scan`](crates/tutti-plugin-scan) | Finding plugin files, deciding what to scan, judging a scan's result, and the crash sentinel. |
| [`tutti-plugin-probe`](crates/tutti-plugin-probe) | Describing plugins out of process, with time limits, so a crashing plugin cannot take the host down. |
| [`tutti-plugin-client`](crates/tutti-plugin-client) | Loading plugins in a server process, from the app's side: a plugin that crashes or hangs takes the server, not the app. |
| [`tutti-plugin-server`](crates/tutti-plugin-server) | The server process: what hosts the plugins for one client. |
| [`tutti-plugin-wire`](crates/tutti-plugin-wire) | The messages the client and the server speak. |
| [`tutti-plugin-child`](crates/tutti-plugin-child) | The Windows calls around a child process: no crash dialogs, and permission to put a window in front. |

## Testing

```bash
cargo build -p tutti-clap-test-plugin -p tutti-vst3-test-plugin --all-targets   # the libraries `describe`'s tests open
cargo build -p tutti-fault-plugin                                                # the library the probe's and server's tests open
cargo build -p tutti-shared-plugin                                               # the library the server's tests open
cargo nextest run --workspace --all-features   # not `cargo test`: nextest isolates each test
cargo test --workspace --all-features --doc    # nextest does not run doctests
```

A missing plugin library fails the tests; it never skips them. Run the same with and without `--all-features`, and with
`--features clap` and `--features vst3` alone. `CLAUDE.md` has the full list CI runs.

## Status

Under construction.

## Trademarks

VST is a registered trademark of Steinberg Media Technologies GmbH.

## Licence

MIT or Apache-2.0, at your option.
