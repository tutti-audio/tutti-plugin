# Changelog

## Unreleased

- **Breaking:** `Reply` is here now, for every host, and is a `Future`. It comes with its sending end `Replier`, the trait `Gone`, `RecvTimeoutError` and `TryRecvError`. It may cross threads when its value may. A reply whose answer can no longer come fails with `ErrorKind::Gone`.
- `Output::losses` counts by cause in every format: what has no form here or nowhere to go is `refused`, no longer `lost`. The totals are the same.
