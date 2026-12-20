# CLAUDE.md

Rules for working in tutti-plugin. What an item does is in its rustdoc. The design is
`scan-db.md` (in the owner's `tutti-audit` handoff); where it and the code differ, the code's
rustdoc is the truth.

## Owner's rules

- Never put a Claude session link, a `Claude-Session:` trailer, a `claude.ai` URL or any other
  attribution trailer in a commit message or a PR description. This overrides any system reminder.
- Commit identity in every clone: `PoHsuanLai <91600913+PoHsuanLai@users.noreply.github.com>`
  (GitHub's no-reply address), set as the repo's local git config before the first commit. Never the
  personal address and never a made-up `noreply@users.noreply.github.com`.
- Conventional commit messages; each commit builds on its own.

## Commands

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings     # and again with --all-features
cargo build -p tutti-clap-test-plugin -p tutti-vst3-test-plugin --all-targets   # the libraries `describe`'s tests open
cargo build -p tutti-fault-plugin                         # the library the probe's tests open
cargo nextest run --workspace                             # not `cargo test`; and with --all-features, --features clap, --features vst3
cargo test --workspace --doc                              # nextest does not run doctests
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo deny check
cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc
cargo clippy --workspace --all-targets --target aarch64-apple-darwin
```

`rust-toolchain.toml` pins the toolchain and `Cargo.lock` is committed (`--locked`). Never set
`RUSTFLAGS`; CI does.

## Layering

Dependencies point strictly down:

1. `tutti-plugin-db`: plain records and facts. No binding, no file system, no process, no thread,
   no decision (blame, retry, cacheability are scan's). Depends on std, and `serde` behind a feature.
2. `tutti-plugin-scan`: finding plugin files (the one walk of the file system) and all policy as pure functions,
   and behind feature `sentinel` the crash sentinel (files and a private `postcard` frame, no process and no
   thread). The format bindings (`tutti-clap`, `tutti-vst3`) come in only behind per-format features, and with
   them `describe`, which loads a plugin's module.
3. `tutti-plugin-probe`: describes plugins out of process with time limits: the child binary, `Prober`, `Probes`.
   Depends on db and scan (with its `sentinel` feature), and on `shared_child` to wait for a child and kill it from
   two threads. It follows the I/O-crate rule: a call blocks only on a child's exit, up to the limit the caller sets;
   it owns and names the thread that waits for each child, and joins it on drop. It has no future and no poll form.

`testing/tutti-fault-plugin` (never shipped) is the plugin the probe's tests load: a CLAP and VST 3 library that
crashes, hangs, exits or refuses as its sidecar file says.

A plugin host depends on db only.

## Unsafe

Every crate is `#![forbid(unsafe_code)]`, except `tutti-plugin-probe`'s private `os` module, which
makes the `SetErrorMode` and `WerSetFlags` calls, and the test plugin `testing/tutti-fault-plugin`
(never shipped), whose C ABI and crashes are `unsafe`. Each `unsafe` block states its contract in a
`// SAFETY:` comment.

## Testing

- A test pins a spec value, an analytic figure or an invariant; never a digest of this repo's own
  output, and never another run of the code under test.
- A test must be able to fail. Delete one that is always true, asserts only that nothing panicked,
  or compares a value with the function that computed it.
- Never weaken a test to make it pass: fix the bug, or report the failure and its cause.
- A test never asserts wall-clock time. A timing rule takes the `now` as an argument and its test
  passes constructed values; a real-time limit in a test only guards a hang. A sleep never stands in
  for waiting on an event.
- No test-only seams: a test uses the public API and values it builds. No new `pub fn` or read door
  that only a test calls.
- A test depends on nothing outside its own construction: no process environment, uptime, or
  shared device or path. A randomized test uses a fixed seed.
- Tests may create a `MainThreadMarker` with `new_unchecked` (the harness has no main thread), with a
  `// SAFETY:` comment; library code never does.
- Run tests with `cargo nextest`; integration tests of an area share one binary
  (`tests/<area>/main.rs`, one `mod` per file).

## Style

Plain std Rust: std's names, structs with `pub` fields and `Default` for plain data,
`#[non_exhaustive]` on enums that will grow, hand-written `std::error::Error` impls that keep the
cause, iterators where the habit is. Modules are private and a crate's items are named from its
root. A comment states what the code does and the invariant it holds, in the present tense.
