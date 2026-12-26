# tutti-plugin-db

The list of audio plugins installed on a computer: which files hold which plugins, and which files
would not open.

With it you can:

- list the installed plugins and say whether each is an instrument or an effect
- find a plugin again by its id, also after its file has moved
- see why a plugin file failed to load
- save the list and load it, so that the next start does not have to open every plugin again

This crate only holds the list: it opens no plugin and reads no file. The scanner that fills it is
in [`tutti-plugin`](../tutti-plugin), the crate most apps should use. An app that only reads the
list needs this crate alone.

## Example

```rust
use tutti_plugin_db::{Database, PluginId};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let database = Database::new();

    // An id is what a project stores: the format and the plugin's own id.
    let id: PluginId = "clap:com.example.synth".parse()?;
    assert!(database.preferred(&id).is_none());
    Ok(())
}
```

A real app gets a filled database from a scan, or loads the one it saved.

## Features

`serde` (off by default) lets you save and load the database, in any format you like.

The crate documentation (`cargo doc --open -p tutti-plugin-db`) has more.

Part of [tutti-plugin](https://github.com/tutti-audio/tutti-plugin).

## License

Licensed under either of
[Apache License, Version 2.0](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-MIT) at your option.
