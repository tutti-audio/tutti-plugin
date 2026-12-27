# tutti-plugin-scan

Finds the audio plugins installed on a computer: CLAP, VST 3 and, on macOS, Audio Units.

With it you can:

- list the plugins in the standard folders and in your own
- keep the list up to date, opening only what is new or has changed
- list the presets installed for a plugin
- survive a broken plugin: each file is opened in a second process, under a time limit

Most apps use this through [`tutti-plugin`](../tutti-plugin), as its `scan` module.

## Example

```rust,no_run
use tutti_plugin_scan::Scanner;
use tutti_plugin_scan::tutti_plugin_db::Database;

fn main() -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
    // Must come first: the scanner starts this same program to open a plugin file.
    if tutti_plugin_scan::started_as_child() {
        return Ok(tutti_plugin_scan::run_child().into());
    }

    let mut database = Database::new();
    let scanner = Scanner::new(std::env::current_exe()?, "scan-state")?.with_standard_folders();
    for step in scanner.scan(&mut database) {
        println!("{step:?}");
    }
    Ok(std::process::ExitCode::SUCCESS)
}
```

A `for` loop over a scan blocks while a file is being opened, so give it a thread of its own, or await
the steps: a scan is a stream too.
`CancelHandle` stops it from another thread.

The second process must be the same build as your app. You can also use the `tutti-plugin-scan`
program of this crate for it.

Loading a plugin runs its code, with all the rights of your user: scan plugins you trust.

## Features

`clap` and `vst3` are the formats of plugin files. Both are off by default, and you need at least
one. `au` adds the Audio Units of macOS.

The crate documentation (`cargo doc --open -p tutti-plugin-scan --features clap,vst3`) has the
details.

Part of [tutti-plugin](https://github.com/tutti-audio/tutti-plugin).

## License

Licensed under either of
[Apache License, Version 2.0](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-MIT) at your option.
