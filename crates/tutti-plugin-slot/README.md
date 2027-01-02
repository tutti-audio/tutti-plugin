# tutti-plugin-slot

A place in an app's audio graph for a plugin. The slot stays while the plugin in it is loaded,
replaced, restarted or saved, its knobs keep what you set, and the audio thread gets a plugin or a
gap that fades, never a wait.

It takes a plugin in your own process (`tutti-plugin-host`, features `clap`, `vst3` and `au`) or in
a server (`tutti-plugin-client`, feature `server`).

A slot is for one plugin: `install` takes another instance of it, after a crash for one, and gives
it what the last one had. `replace` takes another plugin. What you save of a slot names its plugin
and its knobs, and can be restored where the plugin cannot be loaded.

The plugin in the slot plays on while an `install` or a `replace` makes the new one ready, which
then takes over in one block with a fade. `configure` and a restart the plugin asks for activate
the same instance again, so they have a gap, as a crash has. A plugin server that crashed is gone
with its plugin: start a new one and `install` from it. `remove` takes the plugin out and leaves
the knobs for the next one.

A slot of `f32` or of `f64` plays every plugin. One that does not take the slot's sample type, as
most plugins in an `f64` graph, takes the other, and the slot converts each block both ways, with
buffers made at the activation. `is_converting` says when it does.

For an app that keeps projects: `save` is never refused, and where the plugin ended, hung or
refused, its error still has what the slot knows. What is saved has each knob's value and name, the
bypass and the track's name. `node_epoch` says when a node made before no longer fits the slot.

[`examples/app.rs`](examples/app.rs) is what an app does with one; the crate's documentation shows
it.
