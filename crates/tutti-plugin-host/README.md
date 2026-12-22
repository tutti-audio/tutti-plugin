# tutti-plugin-host

Hosts CLAP and VST 3 plugins in process. One vocabulary (`tutti-plugin-types`) over both bindings, one module per
format behind the features `clap` and `vst3` (none on by default, and at least one is required: with neither, the crate
does not compile). `serde` forwards to the value crates.

- `Host`: who is hosting (a name, a version, and a wake the plugin may raise from any thread).
- `Load`: an inert value naming a plugin file's path, an id and a host; `run(main)` loads it on the main thread. A
  database row gives its `load_path`, not `path`: a bundle's module is named after it.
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
  `Processor::reset` clears the plugin's audio.
- `Processor::push_event`, `push_param` and `push_modulation`: the events, parameter changes and (CLAP) parameter
  modulations of the next block, each at its offset.
  A VST 3 control change, channel pressure or pitch bend is given to the plugin as a change of the parameter its
  `IMidiMapping` named at activation, and is refused when it named none.
- `Processor::in_gesture`: whether the plugin's user has a gesture open on a parameter in the plugin's own window. The
  layer arbitrates nothing: what is pushed during a gesture is delivered.
- `Controller::set` and `value`: parameter values, normalized. A value set is carried as the latest per parameter,
  given to the plugin at offset 0 of the processor's next block, and listed by `pending` until the plugin has taken
  it. A VST 3 controller is told at the call; of pushed changes, mapped MIDI messages and the values the plugin wrote,
  at the next `take_notices` after their block. `to_plain`, `to_normalized`, `value_to_text` and `text_to_value` are
  the range's for CLAP's plain values and the plugin's for VST 3's and for text; `params` lists an active plugin's.
  `tell_edit_controller` is for a caller that gives the processor a value itself: it tells a VST 3 edit controller
  alone, and does nothing for CLAP.
- `Output`: the events and parameter values the plugin wrote in the last block, a CLAP plugin's gestured values not
  among them.
- `Plugin::take_notices` and `Controller::take_notices`: what the plugin told the host (a restart, changed parameters or ports' names, its tail, a
  changed state, a request to be processed or for its editor), each once, and then the edits its user made, in order:
  a gesture's begin and end, the values, and VST 3's edit groups. A VST 3 edit's value is also given to the processor.
  A deactivation gives back what no take had returned (`Deactivated::notices`). `counts` is what went wrong on the
  main side.
- `Plugin` and `Controller` `save` and `restore`: the plugin's `State`, its own bytes (and a VST 3 controller's) with
  the values it had not taken. Restoring while active replaces what was set before. A deactivation gives back the
  values not taken (`Deactivated::pending`), which an inactive plugin's `save` does not hold: the app puts them in
  the state.
- `Plugin::run_loop` and `Controller::run_loop`: the plugin's timers and, on unix, file descriptors. The layer starts
  no thread and waits on nothing: the app waits until `deadline` or a descriptor of `fds`, then calls `poll(now)` or
  `fd_ready`. On Linux most plugins' windows draw from it.
- Re-exported: the crates whose types the API has (`tutti_plugin_db`, `tutti_plugin_types`, `tutti_buffers`,
  `tutti_events`, `tutti_midi1`, `tutti_music`, `tutti_param`, `tutti_units`, the bindings, `raw_window_handle`,
  `web_time`). `Process`, `Output`, `Closed`, `Failed` and the counts are `tutti-plugin-types`', named here too.
- `Failed<T>`: a call that consumed a value and did not happen, with the value and the cause.
- ARA, behind the feature `ara` (off by default; it needs a format feature too): `Plugin::ara_factory`, `bind_ara` and
  `ara_playback_renderer` over `tutti-ara`, which is re-exported for the rest. Bind right after `Load::run`, before the
  first `ports`, `activate`, `restore` or `editor`.

## What an app does

Load on the main thread; serve the run loop; on Windows and macOS also run the platform's event loop, or an editor is
blank; take notices after calls and blocks and on the wake; run blocks from the audio callback (the layer flushes
denormals around the plugin's calls); stop the callback before `Controller::close` (a drop waits for a block in
flight). The layer never changes the working directory.

## What it does not do

`as_clap` and `as_vst3` reach the main thread only, so a running processor cannot be given CLAP per-note, per-key or
per-channel parameter modulation and values, chord, scale or text expressions, MIDI 2.0 or in-place
buffers. A load offers a fixed set of host extensions. The crate docs list them and say where to go.

The crate depends on the db (identity) and the types (values) and on neither scan nor probe, and the layer stands on
its own: it assumes no graph, session or executor. The contract that runs every case against every format is
`testing/tutti-plugin-contract`.
