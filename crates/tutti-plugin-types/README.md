# tutti-plugin-types

Events, parameters, ports, settings, state and errors for hosting CLAP and VST 3 plugins and Audio Units. It only
describes them: it loads no plugin, touches no file and starts no thread or process. The feature `serde` saves and loads them.

- `Error { kind, reason, source }` and `ErrorKind`: what a plugin call refused and why.
- `InstanceId`: names one loaded plugin instance.
- `ParamInfo { id, name, group, range, default, flags }` and `ParamFlags`: what a plugin says of one parameter.
- `Ports`, `AudioPort`, `EventPort`, `Layout`: the ports a plugin declares, per direction, and the active layout.
- `PortConfig`, `PortConfigId`: a set of audio ports a plugin offers ready-made.
- `Setup`, `Capacity`, `ProcessMode`, `Activation`: what a plugin is activated with and what it reports.
- `Event`, `Expression`, `NoteId`, `ParamChange`, `ParamModulation`, `OutEvent`: what a plugin is given and writes in a block
  (notes, note expressions, MIDI and SysEx messages, both ways), timed by `tutti_events::Timed`.
- `Process` and `Output`: the block a processor is handed, and where what the plugin writes goes. An `Output` has a
  fixed capacity, allocates nothing after `new`, and counts what does not fit.
- `Transport`: where the app's timeline is at a block.
- `Closed`, `PluginLog`, `LogSeverity`: what closing a plugin answers.
- `PluginSource`: which plugin to load: a path, a path with an id, a row of the database, or an id alone (an Audio
  Unit).
- `Host`: who is hosting, and the function that a plugin or a server's answer calls (`with_notify`).
- `PushError`, `ProcessError`: a refused event or parameter change with the item given back, and why a block did not run.
- `Deactivated`: what the end of an activation gave back.
- `Failed<T>`: a call that consumed a value and did not happen, with the value and the cause.
- `ProcessorCounts`, `ControllerCounts`: what a host counted on each side.
- `Notice`, `RestartReasons`: what a plugin tells its host.
- `State`: a plugin's saved state.

The crate is part of a layer that stands on its own: it assumes no graph, session or executor.
