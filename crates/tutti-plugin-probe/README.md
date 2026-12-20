# tutti-plugin-probe

Describes plugin files in a child process, under time limits: a plugin that crashes, hangs or aborts costs one probe
and not the app. The decisions (what a probe showed, whose fault a crash is, what to probe next) are
`tutti-plugin-scan`'s; this crate holds what lives in processes.

`Prober::probe` runs one probe and `Prober::probe_all` a list of them, a `Probes`: a blocking iterator that yields each `ProbeOutput` in
the order the probes end. A crash seen among other probes is a suspect, probed again alone before it is blamed. The
app runs both on a thread of its own; there is no future, no poll and no async runtime. `CancelHandle` stops a `Probes` from
another thread, and dropping a `Probes` does the same; neither blames a plugin.

```rust,no_run
use tutti_plugin_probe::{Prober, default_probe_path};
use tutti_plugin_scan::SentinelDir;

# fn run(items: Vec<tutti_plugin_scan::ScanJob>) -> Result<(), Box<dyn std::error::Error>> {
let prober = Prober::new(default_probe_path()?, SentinelDir::open("/var/tmp/my-app/probes")?);
for output in prober.probe_all(items) {
    // Apply `output.pending.result` to your database and save it; then the attempt's files may go.
    output.pending.commit(|_outcome| Ok::<(), std::io::Error>(()))?;
}
# Ok(()) }
```

The package's binary, `tutti-plugin-probe`, is the child, and it must be the same build as the app: its files are
written in a frame that names the build, and a child of another build is refused and blames nobody.
`default_probe_path` finds it next to the running executable, and nowhere else. The formats it opens are the features it
is built with, `clap` and `vst3`.

```bash
cargo build -p tutti-plugin-probe --features clap,vst3
cargo run -p tutti-plugin-probe --features clap,vst3 --example scan                 # list what a scan would probe
cargo run -p tutti-plugin-probe --features clap,vst3 --example scan -- <state dir>  # scan, and keep the database there
```

The `scan` example is an app's whole flow over the standard folders: recover, find, diff, pick, probe, save after each
result. With no argument it only looks, and with no plugin file found it starts no process. Loading a plugin runs its
code: scan plugins you trust. The crate documentation (`cargo doc -p tutti-plugin-probe --open`) has the flow, the
limits, the threads, the errors and the compatibility rule.

Part of [tutti-plugin](https://github.com/tutti-audio/tutti-plugin).

## License

Licensed under either of
[Apache License, Version 2.0](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/tutti-audio/tutti-plugin/blob/main/LICENSE-MIT) at your option.
