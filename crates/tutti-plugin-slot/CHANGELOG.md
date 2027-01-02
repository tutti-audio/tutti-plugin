# Changelog

## Unreleased

- The first version.
- `PluginSlot::start_kept_restart` starts a restart that the slot keeps for the spacing between restarts, for an
  export.
- A restart that a plugin asks for without a reason, as a CLAP plugin's `request_restart` does, is done. One asked
  less than a second after a restart it asked for is done when that second is over, once for however often it was asked.
- `PluginSlot::load` takes the reply of a load and installs what it gives, with the default layout for a slot that
  has had no plugin. Dropping the call stops the load. Where its plugin is not there yet and a wait could hang, as for an
  Audio Unit in this process on the main thread, `wait` and `wait_while_moving` fail with `ErrorKind::WrongThread`.
- `PluginSlot::status` says whether the plugin plays, loads, or why it does not play.
- A replacement that closes the window of the plugin before says `Notice::EditorClosed`.
- A plugin that is replaced, removed or gone has its open gestures and group of edits ended: the app gets their ends
  ahead of what says that it went.
- A knob is not set back by a reading from before your turn of it reached the plugin: one asked before a block took the
  turn, or the old value that a plugin in a process of its own still answers when the slot then asks again right after
  the block.
