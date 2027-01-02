# Changelog

## Unreleased

- The first version.
- `PluginSlot::start_kept_restart` starts a restart that the slot keeps for the spacing between restarts, for an
  export.
- A restart that a plugin asks for without a reason, as a CLAP plugin's `request_restart` does, is done. One asked
  less than a second after a restart it asked for is done when that second is over, once for however often it was asked.
- A knob is not set back by a reading from before your turn of it reached the plugin: one asked before a block took the
  turn, or the old value that a plugin in a process of its own still answers when the slot then asks again right after
  the block.
