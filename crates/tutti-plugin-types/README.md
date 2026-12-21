# tutti-plugin-types

The values a plugin host and its out-of-process twin exchange. Values only: no format binding, no file system, no
process, no thread, no unsafe code. `serde` behind a feature.

- `Error { kind, reason, source }` and `ErrorKind`: what a plugin call refused and why.
- `InstanceId`: names one loaded plugin instance.
- `ParamInfo { id, name, group, range, default, flags }` and `ParamFlags`: what a plugin says of one parameter.

The crate is part of a layer that stands on its own: it assumes no graph, session or executor.
