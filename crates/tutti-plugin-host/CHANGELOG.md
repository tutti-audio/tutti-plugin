# Changelog

## Unreleased

- A pushed change outlasts an older value of its parameter that the block had no room for, or for
  which there was no queue: that value is no longer given by a later block.
- `Plugin` and `Controller` have `vendor` and `version`, the plugin's own, `None` when it gives none
  or a blank one.
- An Audio Unit is given nothing of a Data Entry LSB sent with no parameter selected, and it is now
  counted refused, as a Data Entry MSB is.
- **Breaking:** `Reply` is `tutti_plugin_types::Reply`, a `Future`; its `wait` takes it, and
  `try_wait`, `wait_timeout` and `wait_deadline` borrow it mutably. The reply of an Audio Unit's load
  or window stays usable after a look from another thread than the main one, `wait` on it fails at
  once with `ErrorKind::WrongThread`, and what a reply dropped on another thread leaves behind is
  dropped at the main thread's next call.
