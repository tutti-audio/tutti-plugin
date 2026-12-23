# tutti-plugin

Using audio plugins from a Rust host: finding them, describing them safely, and remembering what was found.

Built on the format bindings in [tutti-plugin-formats](https://github.com/tutti-audio/tutti-plugin-formats)
(`tutti-clap`, `tutti-vst3`): [CLAP](https://github.com/free-audio/clap) and VST® 3.

| Crate | What it is |
|---|---|
| [`tutti-plugin-db`](crates/tutti-plugin-db) | The plugin database: plain records of plugin files, what each holds, and what failed. Pure data, `serde` behind a feature. |
| [`tutti-plugin-types`](crates/tutti-plugin-types) | The values a plugin host takes and gives: events, expressions, parameters, ports, layouts, errors. `serde` behind a feature. |
| [`tutti-plugin-host`](crates/tutti-plugin-host) | Hosting a CLAP or VST 3 plugin in process: audio, events, parameters, state, the editor, and ARA behind a feature. |
| [`tutti-plugin-ump`](crates/tutti-plugin-ump) | Universal MIDI Packets (MIDI 2.0 and 1.0) to a plugin's events, one note id per note, and a plugin's events back. |
| [`tutti-plugin-scan`](crates/tutti-plugin-scan) | Finding plugin files, deciding what to scan, judging a scan's result, and the crash sentinel. |
| [`tutti-plugin-probe`](crates/tutti-plugin-probe) | Describing plugins out of process, with time limits, so a crashing plugin cannot take the host down. |
| [`tutti-plugin-client`](crates/tutti-plugin-client) | Loading plugins in a server process, from the app's side: a plugin that crashes or hangs takes the server, not the app. |
| [`tutti-plugin-server`](crates/tutti-plugin-server) | The server process: a library and the executable that hosts the plugins for one client. |
| [`tutti-plugin-child`](crates/tutti-plugin-child) | What the probe and the server share about a child process: its group or job, and finding its executable. |

A host that only lists plugins depends on `tutti-plugin-db` alone. A host that scans also depends on
`tutti-plugin-scan` and `tutti-plugin-probe`, and ships the probe's binary beside its own executable. A host that
runs plugins in a server depends on `tutti-plugin-client` and ships the server's binary the same way: ports,
parameters, state, notices, blocks and flushes, editors, and ARA behind the `ara` feature of both.

## The flow

Loading a plugin runs its code, which may crash or hang, so a scan never loads one in the app. Data flows one way, and
the app owns the database and the thread:

```text
recover  ->  find_plugin_files  ->  Database::diff  ->  scan_jobs  ->  Prober::probe_all  ->  apply, save, commit
 (scan)           (scan)               (db)             (scan)          (probe)           (db, the app)
```

1. `recover` the attempts the last run left (a crash, or a result that was not saved), and apply and commit each.
2. `find_plugin_files` over the standard folders (`standard_roots`) and any folder of the app's own.
3. `Database::diff` them against the saved database; apply what needs no process; `scan_jobs` picks the rest.
4. `Prober::probe_all` probes the picks in child processes, under time limits, on a thread of the app's own.
5. For each result: `Database::insert` its row, save the database, then `commit` it. A crash seen once is a suspect
   and is probed again alone before a plugin is blamed.

`cargo run -p tutti-plugin-probe --features clap,vst3 --example scan` is the whole flow in one file, and the `usage`
integration test in `crates/tutti-plugin-probe/tests/probe` runs it over the test plugins. Each crate's documentation
(`cargo doc --workspace --no-deps --open`) has its flow, threads, errors, persistence and compatibility rule.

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
