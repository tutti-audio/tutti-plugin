# tutti-plugin-scan

Plugin scanning policy, as pure functions over the values of `tutti-plugin-db`: which files to probe (`scan_jobs`,
`given_up`), what an attempt's evidence means for a row (`ProbeResult::outcome`: blame only on evidence, a
suspect confirmed only by attempts that ran alone), and what a plugin is for (`role`). It runs nothing: a child process
that loads plugin code is `tutti-plugin-probe`'s.

An app scans in five steps, and each is one call of this crate (steps 1 and 2 behind a feature, below):

1. `recover` the attempts the last run left, and apply and commit each (a crash, or a result that was not saved);
2. `find_plugin_files` over `Root`s (`standard_roots` gives the formats' own folders);
3. `Database::diff` the found files against the rows, apply what needs no process, and `scan_jobs` the rest;
4. probe the picks in child processes (`tutti-plugin-probe`);
5. insert each `Outcome`'s row, save the database, and then `commit` its `Pending`.

Nothing is logged: what a step could not do is in what it answers, down to the sentinel files `commit` could not delete
(its `Undeleted` error). The cleanup `recover` does on the way is best effort: a file it cannot delete stays, and the
next recovery tries again.

Features (all off by default):

- `clap` and `vst3`: the format's bindings, its standard folders, `find_plugin_files`, `plugin_file_at`, and
  `describe`, which loads one file's module and copies what it lists (it runs plugin code: a probe's child calls it).
- `sentinel`: the crash sentinel, a record on disk of what an attempt was doing, which a crash leaves for the next
  start to read (`SentinelDir`, `Sentinel`, `recover`, `Pending`). Its files are written by one build and read by the
  same build: a file of another build is reported as unreadable and blames nobody.
- `serde`: `Serialize` and `Deserialize` for `Attempt` and `DescribeError`.

The crate spawns no process and starts no thread. `find_plugin_files`, `plugin_file_at` and `recover` block as long as
the file system takes, so an app runs them on a thread of its own; on Windows a refused create or rename of a sentinel
file is tried again for at most 400 ms. The crate documentation (`cargo doc -p tutti-plugin-scan --open`) has the flow
in full, the threading rules, the errors and the compatibility rule.

Part of [tutti-plugin](https://github.com/tutti-audio/tutti-plugin).

## License

Licensed under either of
[Apache License, Version 2.0](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-MIT) at your option.
