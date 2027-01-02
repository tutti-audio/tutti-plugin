# Changelog

## Unreleased

- The first version.
- `PluginSlot::start_kept_restart` starts a restart that the slot keeps for the spacing between restarts, for an
  export.
- A restart that a plugin asks for without a reason, as a CLAP plugin's `request_restart` does, is done. One asked
  less than a second after a restart it asked for is done when that second is over, once for however often it was asked.
- A knob is not set back to the value from before a block that carried your turn of it, which a plugin in a process of
  its own can still answer for a moment.
