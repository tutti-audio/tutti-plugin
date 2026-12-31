# tutti-plugin-slot

A place in an app's audio graph for a plugin. The slot stays while the plugin in it is loaded,
replaced, restarted or saved, its knobs keep what you set, and the audio thread gets a plugin or a
gap that fades, never a wait.

It takes a plugin in your own process (`tutti-plugin-host`, features `clap`, `vst3` and `au`) or in
a server (`tutti-plugin-client`, feature `server`).

See the crate's documentation for an example.
