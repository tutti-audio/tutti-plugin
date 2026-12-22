# tutti-plugin-server

The process plugins run in for `tutti-plugin-client`, so that a plugin that crashes or hangs ends this process and not
the app. It runs `tutti-plugin-host`; the formats are its features (`clap`, `vst3`; no default, at least one).

Ship the executable beside the app's, built from the same revision as the client:

```bash
cargo build -p tutti-plugin-server --features clap,vst3
```

An app may ship an executable of its own instead, whose `main` is `tutti_plugin_server::run()`.

## Licence

MIT or Apache-2.0, at your option.
