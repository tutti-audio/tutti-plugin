# tutti-plugin-server

The process plugins run in for `tutti-plugin-client`, so that a plugin that crashes or hangs ends this process and not
the app. It runs `tutti-plugin-host`; the formats are its features (`clap`, `vst3` and `au`, for Audio Units on macOS;
none is on by default, and `clap` or `vst3` is needed). On Linux, its audio threads take real-time priority from the system, or else from the RealtimeKit
service (feature `rtkit`, on by default); the crate's docs say on what terms.

An app ships no server program: `ChildProgram::init` of [`tutti-plugin`](../tutti-plugin) makes the app its own. The
server is `run()`, called on the main thread of the process the client started, and it must be built from the same
revision as the client. The package's executable is that call alone.

The server's main thread is the plugins' main thread: their timers, descriptors and window messages are served there,
as each OS has it, with no call of the app's.

## Licence

MIT or Apache-2.0, at your option.
