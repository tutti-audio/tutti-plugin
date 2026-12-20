# tutti-plugin-scan

Plugin scanning policy, as pure functions over the values of `tutti-plugin-db`: which files to probe (`to_scan`,
`left_unscanned`), what an attempt's evidence means for a row (`ProbeResult::outcome`: blame only on evidence, a
suspect confirmed only by attempts that ran alone), and what a plugin is for (`role`). It runs nothing: a child process
that loads plugin code is `tutti-plugin-probe`'s.

An app scans in five steps, and each is one call of this crate (steps 1 and 2 behind a feature, below):

1. `recover` the attempts the last run left, and apply and commit each (a crash, or a result that was not saved);
2. `find_plugin_files` over `Root`s (`standard_roots_from_process` gives the formats' own folders);
3. `Database::diff` the found files against the rows, apply what needs no process, and `to_scan` the rest;
4. probe the picks in child processes (`tutti-plugin-probe`);
5. apply each `Outcome`, save the database, and then `commit` its `Pending`.

Features (all off by default):

- `clap` and `vst3`: the format's bindings, its standard folders, `find_plugin_files`, `plugin_file_at`, and
  `describe`, which loads one file's module and copies what it lists (it runs plugin code: a probe's child calls it).
- `sentinel`: the crash sentinel, a record on disk of what an attempt was doing, which a crash leaves for the next
  start to read (`SentinelDir`, `Sentinel`, `recover`, `Pending`). Its files are written by one build and read by the
  same build: a file of another build is reported as unreadable and blames nobody.
- `serde`: `Serialize` and `Deserialize` for `Attempt` and `Finding`.

The crate spawns no process and starts no thread. `find_plugin_files`, `plugin_file_at` and `recover` block as long as
the file system takes, so an app runs them on a thread of its own; on Windows a refused create or rename of a sentinel
file is tried again for at most 400 ms. The crate documentation (`cargo doc -p tutti-plugin-scan --open`) has the flow
in full, the threading rules, the errors and the compatibility rule.

Part of [tutti-plugin](https://github.com/tutti-audio/tutti-plugin).

## License

Licensed under either of
[Apache License, Version 2.0](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-MIT) at your option.
