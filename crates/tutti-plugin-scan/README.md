# tutti-plugin-scan

Finds the CLAP, VST 3 and Audio Unit plugins installed on a computer and keeps a database of them up to date. To know what is in a
plugin file, it has to be opened, and a broken plugin can crash or hang: the `Scanner` opens each file in a child
process under a time limit, so a plugin that crashes is recorded as failed and the app keeps running. Audio Units are
in a list that macOS keeps, which is read without opening one.

A scan is a blocking iterator: it searches the folders, opens each new or changed file, and changes the database a step
at a time, so that the app can save after each. A crash seen among other files is a suspect, opened again alone after the others, before
it is blamed. `CancelHandle` stops a scan from another thread, and dropping a scan does the same; neither blames a
plugin. There is no future and no async runtime: the app scans on a thread of its own.

The child is a program that calls `run_child()` when `started_as_child()` says so, and it must be the same build as the
app: the files of its state folder are read by the build that wrote them. An app can be its own child, as
`ChildProgram::init` of [`tutti-plugin`](../tutti-plugin) makes it; the `tutti-plugin-scan` binary is one too.

`Scanner::presets` lists the presets installed for a plugin: a CLAP plugin is asked for them in a child process, and
VST 3's `.vstpreset` files are read from their folders. An Audio Unit is loaded in a child process
and asked for the ones it comes with.

Features: `clap` and `vst3`, the formats of plugin files, of which at least one is required, and `au` for the Audio
Units of macOS.

Loading a plugin runs its code: scan plugins you trust. The crate documentation (`cargo doc -p tutti-plugin-scan
--open`) has the details.

Part of [tutti-plugin](https://github.com/tutti-audio/tutti-plugin).

## License

Licensed under either of
[Apache License, Version 2.0](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-MIT) at your option.
