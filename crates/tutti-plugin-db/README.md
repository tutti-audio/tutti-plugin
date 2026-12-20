# tutti-plugin-db

The plugin database: plain records of plugin files, what each file holds, and what failed to load. Pure data:
it loads no code, touches no file system, names no plugin format's binding and decides nothing. A scanner
(`tutti-plugin-scan`) fills it; a host reads it.

```rust
use tutti_plugin_db::{Database, PluginId};

let db = Database::new();
let id: PluginId = "clap:com.example.synth".parse()?;
assert!(db.resolve(&id).is_none());
# Ok::<(), tutti_plugin_db::ParseIdError>(())
```

Cargo feature `serde` (off by default): `Serialize` and `Deserialize` for every record and for `Database`.

Part of [tutti-plugin](https://github.com/tutti-audio/tutti-plugin).

## License

Licensed under either of
[Apache License, Version 2.0](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-MIT) at your option.
