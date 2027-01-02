# Changelog

## Unreleased

- `hosting::may_block` says whether the thread may block, or a plugin server in the app runs on it.
- `Reply::blocking_error` returns the error a wait on this thread would fail with, for code that waits by its own
  means.
- The module `gesture_ends`, hidden from the docs: how the plugin hosts end the gestures of a CLAP
  plugin from the main thread, and how a plugin server's client hears of them.
- `ErrorKind::LoadedInProcess`: the system loaded an Audio Unit in your process, though a separate
  one was asked for.
- A thread that runs a plugin server in the app never blocks: there `Reply::wait`, `wait_timeout`
  and `wait_deadline` return an answer that is there, and with none fail at once with
  `ErrorKind::WrongThread`. In the hidden module `hosting`, `never_block` marks a thread so and
  `NoAnswer` has `would_block`, the error of a wait that was refused. **Breaking** for a host that
  implements `NoAnswer`: it is required.
- `TurnTable::draw_after`, for a plugin server's table that takes the place of the host's own.
- `PushErrorKind::NoPlugin`: no plugin takes what is pushed now, as in a gap of a plugin slot.
- `Capacity::notes` is also the number of places a block keeps for Note Offs beyond
  `Capacity::events`.
- In the hidden module `turn_table`, `Blocks` knows the newest load asked of the plugin, so that a
  block that begins after it does not give what was pushed before it.
- The plugin keeps `Deactivated::pending`: the list is to be read, and no longer has to be set
  again. `Notice::SetRefused` also says that a kept value could not be given to the plugin.
- **Breaking:** `Deactivated` has no `notices`: the host keeps them in its stream of reports.
- `Report`, `ValueMark`, `Exit` and `ExitCause` are here now, for every host: what a plugin says,
  as one stream. They came from `tutti-plugin`, which still exports them.
- The module `turn_table`, hidden from the docs: how the plugin hosts order the values of the
  parameters. The crate depends on `tutti-rt-seqlock` for it.
- With `serde`, the crate builds for systems other than unix and Windows, such as
  `wasm32-unknown-unknown`. There a binary format reads a `PresetLocation` saved on unix or Windows
  if its path is text, and writes it as unix does. The saved form on unix and Windows is as before.
- **Breaking:** `Reply` is here now, for every host, and is a `Future`. `WaitTimeoutError` and `TryWaitError` come with it. `wait` takes the reply and the other ways to look take `&mut`. What a host makes replies with, `ReplySender` and the trait `NoAnswer` among it, is in the new module `hosting`. It may cross threads when its value may. A reply whose answer can no longer come fails with `ErrorKind::Gone`.
- `Output::losses` counts by cause in every format: what has no form here or nowhere to go is `refused`, no longer `lost`. The totals are the same.
