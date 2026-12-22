# tutti-plugin-host

Hosts CLAP and VST 3 plugins in process. One vocabulary (`tutti-plugin-types`) over both bindings, one module per
format behind the features `clap` and `vst3` (none on by default, and at least one is required: with neither, the crate
does not compile). `serde` forwards to the value crates.

- `Host`: who is hosting (a name, a version, and a wake the plugin may raise from any thread).
- `Load`: an inert value naming a plugin file, an id and a host; `run(main)` loads it on the main thread.
- `Plugin`: a loaded plugin, one arm per format; `id`, `close`, and `as_clap` / `as_vst3` for what only one format has.
- `Plugin::ports` and `Plugin::params`: what a plugin declares before it is activated. A port that cannot be read fails
  the call (an index is a position in its own list); `params` answers one `Result`
  per declared parameter, in the plugin's order, so one that cannot be read is an `Err` at its position.
- `Plugin::activate::<F>(Setup)`: a `Controller` (main thread, `!Send`) and a `Processor<F>` (`Send`; the width is its
  type); a refused activation hands the plugin back. `Controller::deactivate` and `close` take the processor back and
  answer what the plugin's end did (`Deactivated`; `Closed::refused` and, for CLAP, `Closed::plugin_logs`: a refused
  `setActive(false)`, the last log messages); a
  restart is a deactivate and then an activate. A layout that asks a port for other channels is offered to the
  plugin and read back: a plugin that does not grant them is `Refused`.
- `Processor::process`: one `Process` block of audio and an `Output`, with denormals flushed to zero and no
  allocation, lock or wait; a block that did not run is a `ProcessError`, counted in `Processor::counts`.
  `Processor::reset` clears the plugin's audio. What a plugin
  writes in a block is not delivered yet: `Output::lost` counts it.
- `Failed<T>`: a call that consumed a value and did not happen, with the value and the cause.

The crate depends on the db (identity) and the types (values) and on neither scan nor probe, and the layer stands on
its own: it assumes no graph, session or executor. The contract that runs every case against every format is
`testing/tutti-plugin-contract`.
