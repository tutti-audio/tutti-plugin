# Changelog

## Unreleased

- The first version.
- A restart that a plugin asks for without a reason, as a CLAP plugin's `request_restart` does, is done. One asked
  less than a second after a restart it asked for is done when that second is over, once for however often it was asked.
