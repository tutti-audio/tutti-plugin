# tutti-plugin

Using audio plugins from a Rust host: finding them, describing them safely, and remembering what was found.

Built on the format bindings in [tutti-plugin-formats](https://github.com/tutti-audio/tutti-plugin-formats)
(`tutti-clap`, `tutti-vst3`): [CLAP](https://github.com/free-audio/clap) and VST® 3.

An app depends on [`tutti-plugin`](crates/tutti-plugin), which finds plugins, runs them in process or in a server, and
has an example for each. The other crates are what it is made of.

| Crate | What it is |
|---|---|
| [`tutti-plugin`](crates/tutti-plugin) | The one crate an app uses. |
| [`tutti-plugin-db`](crates/tutti-plugin-db) | The plugin database: plain records of plugin files, what each holds, and what failed. Pure data, `serde` behind a feature. |
| [`tutti-plugin-types`](crates/tutti-plugin-types) | The values a plugin host takes and gives: events, expressions, parameters, ports, layouts, errors. `serde` behind a feature. |
| [`tutti-plugin-host`](crates/tutti-plugin-host) | Hosting a CLAP or VST 3 plugin in process: audio, events, parameters, state, the editor, and ARA behind a feature. |
| [`tutti-plugin-ump`](crates/tutti-plugin-ump) | Universal MIDI Packets (MIDI 2.0 and 1.0) to a plugin's events, one note id per note, and a plugin's events back. |
| [`tutti-plugin-scan`](crates/tutti-plugin-scan) | Finding plugin files, deciding what to scan, judging a scan's result, and the crash sentinel. |
| [`tutti-plugin-probe`](crates/tutti-plugin-probe) | Describing plugins out of process, with time limits, so a crashing plugin cannot take the host down. |
| [`tutti-plugin-client`](crates/tutti-plugin-client) | Loading plugins in a server process, from the app's side: a plugin that crashes or hangs takes the server, not the app. |
| [`tutti-plugin-server`](crates/tutti-plugin-server) | The server process: what hosts the plugins for one client. |
| [`tutti-plugin-wire`](crates/tutti-plugin-wire) | The messages the client and the server speak. |
| [`tutti-plugin-child`](crates/tutti-plugin-child) | What the probe and the server share about a child process: its group or job, no crash dialogs, and an immediate exit. |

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

`cargo run -p tutti-plugin --features serde --example scan -- <state folder>` is the whole program.

The crates save no file and pick no format: the app does, with `serde` behind the `serde` feature of
`tutti-plugin-db`. The minimum Rust version is in `Cargo.toml` (`rust-version`).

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
