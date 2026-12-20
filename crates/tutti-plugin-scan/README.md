# tutti-plugin-scan

Plugin scanning policy, as pure functions over the values of `tutti-plugin-db`: which files to probe
(`to_scan`, `left_unscanned`), what an attempt's evidence means for a row (`ProbeResult::outcome`: blame only on
evidence, a suspect confirmed only by attempts that ran alone), and what a plugin is for (`role`). Behind the
`sentinel` feature, the crash sentinel: a record on disk of what an attempt was doing, which a crash leaves for the
next start to read (`SentinelDir`, `Sentinel`, `recover`, `Pending`).

Behind the `clap` and `vst3` features, finding plugin files (`find_plugin_files` over `Root`s, `plugin_file_at`) and
reading the fingerprints a rescan compares, and `describe`, which loads one file's module and copies what it lists
(it runs plugin code: a probe's child process calls it), through `tutti-clap` and `tutti-vst3`.

It spawns no process and starts no thread; on Windows a refused create or rename of a sentinel file is tried again for at most 400 ms.

Part of [tutti-plugin](https://github.com/tutti-audio/tutti-plugin).

## License

Licensed under either of
[Apache License, Version 2.0](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-MIT) at your option.
