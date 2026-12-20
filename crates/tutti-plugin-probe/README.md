# tutti-plugin-probe

Describes plugin files in a child process, under time limits: a plugin that crashes, hangs or aborts costs one probe
and not the app. The decisions (what a probe showed, whose fault a crash is, what to probe next) are
`tutti-plugin-scan`'s; this crate holds what lives in processes.

`Prober::probe` runs one probe and `Prober::sweep` a list of them, a blocking iterator that yields each `Probed` in
the order the probes end. A crash seen among other probes is a suspect, probed again alone before it is blamed. The
app runs both on a thread of its own; there is no future, no poll and no async runtime. `Canceller` stops a sweep from
another thread, and dropping one does the same; neither blames a plugin.

The package's binary, `tutti-plugin-probe`, is the child. The formats it opens are the features it is built with, `clap`
and `vst3`. `beside_current_exe` finds it next to the running executable, and nowhere else.

Part of [tutti-plugin](https://github.com/tutti-audio/tutti-plugin).

## License

Licensed under either of
[Apache License, Version 2.0](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-MIT) at your option.
