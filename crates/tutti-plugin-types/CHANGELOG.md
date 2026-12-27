# Changelog

## Unreleased

- **Breaking:** `Reply` is here now, for every host, and is a `Future`. `RecvTimeoutError` and `TryRecvError` come with it. `recv` takes the reply and the other ways to look take `&mut`. What a host makes replies with, `ReplySender` and the trait `NoAnswer` among it, is in the new module `hosting`. It may cross threads when its value may. A reply whose answer can no longer come fails with `ErrorKind::Gone`.
- `Output::losses` counts by cause in every format: what has no form here or nowhere to go is `refused`, no longer `lost`. The totals are the same.
