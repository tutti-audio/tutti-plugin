# tutti-plugin-server

The process that audio plugins run in when an app keeps them out of its own process. A plugin that
crashes or hangs then ends this process, and the app keeps running.

Most apps need nothing from this crate: use [`tutti-plugin`](../tutti-plugin), which turns your own
app into the server program. `tutti-plugin-client` is what starts a server and speaks to it.

With the `in-app` feature it also runs on an app's own main thread, on macOS, for Audio Units (`InAppServer`). A
unit's editor then goes into a window of its own, or inside a view of the app's.

A server program of your own is one call, `tutti_plugin_server::run()`, on its main thread. It must
be built from the same revision as the client.

The plugin formats are features (`clap`, `vst3`, and `au` for Audio Units on macOS). None is on by
default, and you need at least one. On Linux, audio threads get real-time priority from the system,
or else from the RealtimeKit service (feature `rtkit`, on by default). The crate documentation
(`cargo doc --open -p tutti-plugin-server --features clap,vst3`) says on what terms.

## License

MIT or Apache-2.0, at your option.
