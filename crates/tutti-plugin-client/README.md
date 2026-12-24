# tutti-plugin-client

Using CLAP and VST 3 plugins, and Audio Units on macOS, that run in a server process of their own (`tutti-plugin-server`), so that a plugin that
crashes or hangs ends that process and not the app. It is not a security sandbox: the server has the user's rights.

An app uses it through [`tutti-plugin`](../tutti-plugin), as its `server` module.

A plugin is loaded, activated and runs blocks as in `tutti-plugin-host`: a `Controller` for the main thread and a
`Processor` for the audio thread, whose block is sent with `send` and taken with `recv_deadline`.

## Licence

MIT or Apache-2.0, at your option.
