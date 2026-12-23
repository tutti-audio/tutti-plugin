# tutti-plugin-probe

Describes plugin files in a child process, under time limits: a plugin that crashes, hangs or aborts costs one probe
and not the app. The decisions (what a probe showed, whose fault a crash is, what to probe next) are
`tutti-plugin-scan`'s; this crate holds what lives in processes.

An app uses its `Scanner`, through [`tutti-plugin`](../tutti-plugin)'s `scan` module: a blocking iterator that searches
the folders, opens each new or changed file in a child, and changes the database a step at a time, so that the app can
save after each. A crash seen among other probes is a suspect, probed again alone before it is blamed. `CancelHandle`
stops a scan from another thread, and dropping a scan does the same; neither blames a plugin. There is no future and no
async runtime: the app scans on a thread of its own.

The child is a program that calls `run()`, and it must be the same build as the app: its files are written in a frame
that names the build, and a child of another build is refused and blames nobody. `ChildProgram::init` of `tutti-plugin`
makes the app its own child. The formats it opens are the features it is built with, `clap` and `vst3`.

Loading a plugin runs its code: scan plugins you trust. The crate documentation (`cargo doc -p tutti-plugin-probe
--open`) has the flow, the limits, the threads, the errors and the compatibility rule.

Part of [tutti-plugin](https://github.com/tutti-audio/tutti-plugin).

## License

Licensed under either of
[Apache License, Version 2.0](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-MIT) at your option.
