# tutti-plugin-host

Runs CLAP and VST 3 plugins, and Audio Units on macOS, inside your app's process, with the same types for every format.
Turn on the features `clap`, `vst3` and `au` that you want (at least one is needed). The feature `serde` saves and loads a plugin's state and the types of
`tutti-plugin-types`.

An app uses it through [`tutti-plugin`](../tutti-plugin), as its `in_process` module.

- `Plugin::load(source, &host, main)`: loads a plugin on the main thread and answers in a `Reply`, which a CLAP or VST 3
  plugin has filled when the call returns and an Audio Unit fills later. The source is a path, a path with an id (for
  a file with several plugins), a row of the database or an Audio Unit's id.
- `Plugin`: a loaded plugin; `id`, `close`, and `as_clap_mut`, `as_vst3_mut` and `as_au_mut` for what only one format has.
- `Plugin::ports` and `Plugin::params`: what a plugin declares before it is activated. A port that cannot be read fails
  the call (an index is a position in its own list); `params` answers one `Result`
  per declared parameter, in the plugin's order, so one that cannot be read is an `Err` at its position.
- `Plugin::activate::<F>(Setup)`: a `Controller` (main thread, `!Send`) and a `Processor<F>` (`Send`; the width is its
  type); a refused activation hands the plugin back. `Controller::deactivate` and `close` take the processor back and
  answer what the plugin's end did (`Deactivated`; `Closed::stop_error` and, for CLAP, `Closed::plugin_logs`: a refused
  `setActive(false)`, the last log messages); a
  restart is a deactivate and then an activate. A layout that asks a port for other channels is offered to the
  plugin and read back: a plugin that does not grant them is `Refused`.
- `Plugin::port_configs`, `current_port_config` and `select_port_config` (CLAP): the sets of audio ports a plugin
  offers ready-made. Selecting one can change how many ports it has, which a layout cannot.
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
  it. An Audio Unit takes it at the call, and `Processor::has_pending_values` is `true` until a block has run with
  it. A VST 3 controller is told at the call; of pushed changes, mapped MIDI messages and the values the plugin wrote,
  at the next `take_notices` after their block. `to_plain`, `to_normalized`, `value_to_text` and `text_to_value` are
  the range's for CLAP's plain values and an Audio Unit's, and the plugin's for VST 3's and for text; `params` lists an active plugin's.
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
- `Editor::open_in`: puts the plugin's window in one of the app's, with the app's answer to the sizes the plugin asks for,
  and returns its size. `Editor::open_sized` sizes the window first; `Editor::defer_destroy` keeps an editor alive
  inside a menu's own event loop.
- `Controller::check_writable`, `Controller::set_controller_value`, `Processor::set_value`,
  `Processor::has_pending_values` and `Processor::take_gestures`: the parts of `Controller::set`, for an app that
  carries values to the audio thread itself.
- `Failed<T>`: a call that consumed a value and did not happen, with the value and the cause.
- ARA, behind the feature `ara` (off by default; it needs a format feature too): `Plugin::ara_factory`, `bind_ara` and
  `ara_playback_renderer` over `tutti-ara`, which is re-exported for the rest. Bind right after the load, before the
  first `ports`, `activate`, `restore` or `editor`.

## What an app does

Load on the main thread; serve the run loop; on Windows and macOS also run the platform's event loop, or an editor is
blank; take notices after calls and blocks and when the notify function runs; run blocks from the audio callback (the layer flushes
denormals around the plugin's calls); stop the callback before `Controller::close` (a drop waits for a block in
flight). The layer never changes the working directory.

## Limits

Some things work only through `as_clap_mut`, `as_vst3_mut` and `as_au_mut`, and some not at all. The `limits` module of the crate's docs
lists them.

The crate depends on the db (identity) and the types (values) and not on the scan, and the layer stands on
its own: it assumes no graph, session or executor. The contract that runs every case against every format is
`testing/tutti-plugin-contract`.
