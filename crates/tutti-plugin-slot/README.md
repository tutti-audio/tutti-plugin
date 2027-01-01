# tutti-plugin-slot

A place in an app's audio graph for a plugin. The slot stays while the plugin in it is loaded,
replaced, restarted or saved, its knobs keep what you set, and the audio thread gets a plugin or a
gap that fades, never a wait.

It takes a plugin in your own process (`tutti-plugin-host`, features `clap`, `vst3` and `au`) or in
a server (`tutti-plugin-client`, feature `server`).

A slot is for one plugin: `install` takes another instance of it, after a crash for one, and gives
it what the last one had. `replace` takes another plugin. What you save of a slot names its plugin
and its knobs, and can be restored where the plugin cannot be loaded.

[`examples/app.rs`](examples/app.rs) is what an app does with one; the crate's documentation shows
it.
