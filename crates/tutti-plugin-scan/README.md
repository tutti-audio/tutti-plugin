# tutti-plugin-scan

Plugin scanning policy, as pure functions over the values of `tutti-plugin-db`: which files to probe
(`to_scan`, `left_unscanned`), what an attempt's evidence means for a row (`ProbeResult::outcome`: blame only on
evidence, a suspect confirmed only by attempts that ran alone), and what a plugin is for (`role`). Behind the
`sentinel` feature, the crash sentinel: a record on disk of what an attempt was doing, which a crash leaves for the
next start to read (`SentinelDir`, `Sentinel`, `recover`, `Pending`).

It spawns no process, waits on none and starts no thread.

Part of [tutti-plugin](https://github.com/tutti-audio/tutti-plugin).

## License

Licensed under either of
[Apache License, Version 2.0](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-MIT) at your option.
