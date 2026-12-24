# tutti-plugin-db

The plugin database: plain records of plugin files, what each file holds, what failed to load, and the plugins
that are in no file. Pure data:
it loads no code, touches no file system, starts no thread, names no plugin format's binding and decides nothing. A
scanner fills it; a host reads it, and a host that only reads depends on
this crate alone.

- A **record is a file**, keyed by its canonical path: a crash happens before any id is known. A record is listed (with its
  plugins), failed, or suspected, and a failure holds the observations that back it.
- A plugin's **identity** is its format and the id the format gives (`clap:<id>`, `vst3:<32 HEX>`, `au:<type>/<subtype>/<manufacturer>`), never a path, so a
  plugin that moves keeps its id.
- An Audio Unit has **no file**: the system lists it, and `Database::set_registered` takes that list. A found plugin's
  `record` is then `None`.
- **Two writes of a file's record**: `Database::insert` and `Database::remove`, as a map's. `SearchResult::diff` compares what a search found with the records;
  `Database::preferred` and `Database::copies` say which file an id is at.
- A `Database` and every record are `Send + Sync + Clone`; a read is `&self`, a write `&mut self`.

```rust
use tutti_plugin_db::{Database, PluginId};

let db = Database::new();
let id: PluginId = "clap:com.example.synth".parse()?;
assert!(db.preferred(&id).is_none());
# Ok::<(), tutti_plugin_db::ParseIdError>(())
```

Cargo feature `serde` (off by default): `Serialize` and `Deserialize` for every record and for `Database`. The app
picks the format and the medium and writes the file atomically; the crate has no `save` or `load`. A document that
would build a record `insert` refuses is an error when read. The serialized shape only grows within a release series, so a
self-describing format (JSON, RON, TOML) survives upgrades; a cache that does not decode is a cue to start empty and
rescan, which costs the failure history.

The crate documentation (`cargo doc -p tutti-plugin-db --open`) has the flow, the threading rules, the errors and the
compatibility rule.

Part of [tutti-plugin](https://github.com/tutti-audio/tutti-plugin).

## License

Licensed under either of
[Apache License, Version 2.0](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-MIT) at your option.
