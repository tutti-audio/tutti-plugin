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
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo clippy --workspace --exclude tutti-plugin --exclude tutti-plugin-scan --exclude tutti-plugin-host --exclude tutti-plugin-contract --exclude tutti-plugin-server --all-targets -- -D warnings   # no feature
cargo clippy -p tutti-plugin-scan --all-targets --features clap -- -D warnings   # and vst3
cargo clippy -p tutti-plugin-host --all-targets --features clap -- -D warnings   # and vst3, clap,ara, vst3,ara; for macOS also au, au,ara
cargo clippy -p tutti-plugin-server --all-targets --features clap -- -D warnings   # and vst3, clap,ara, vst3,ara; its tests need clap,vst3
cargo clippy -p tutti-plugin-server --all-targets --no-default-features --features clap,vst3 -- -D warnings   # without rtkit
cargo clippy -p tutti-plugin-client --all-targets --features ara -- -D warnings
cargo clippy -p tutti-plugin --all-targets --no-default-features --features clap -- -D warnings   # and vst3, and the defaults
cargo check -p tutti-plugin-types -p tutti-plugin-db --all-features --target wasm32-unknown-unknown   # the plain values, where no plugin runs
cargo build -p tutti-clap-test-plugin -p tutti-vst3-test-plugin --all-targets   # the libraries `describe`'s tests open
cargo build -p tutti-fault-plugin                         # the library the scanner's and server's tests open
cargo build -p tutti-shared-plugin                        # the test plugin the host's contract, the scanner's and the server's tests open
cargo build -p tutti-ara-test-shell --lib --examples         # the ARA plugin the contract's ARA tests open, and on macOS its server (not --all-targets)
cargo nextest run --workspace --all-features              # not `cargo test`
cargo nextest run --workspace --exclude tutti-plugin --exclude tutti-plugin-scan --exclude tutti-plugin-host --exclude tutti-plugin-contract --exclude tutti-plugin-server
cargo nextest run -p tutti-plugin-scan --features clap   # and vst3
cargo nextest run -p tutti-plugin-host --features clap     # and vst3, clap,ara, vst3,ara; on macOS also au
cargo test --workspace --all-features --doc               # nextest does not run doctests
cargo test --workspace --exclude tutti-plugin --exclude tutti-plugin-scan --exclude tutti-plugin-host --exclude tutti-plugin-contract --exclude tutti-plugin-server --doc
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --exclude tutti-plugin --exclude tutti-plugin-scan --exclude tutti-plugin-host --exclude tutti-plugin-contract --exclude tutti-plugin-server --no-deps
cargo tree -d --workspace --target all -e normal,build,dev --depth 0 --prefix none   # no `tutti-` line; also with --all-features, --features clap, vst3
cargo deny check
cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc --all-features
cargo clippy --workspace --exclude tutti-plugin --exclude tutti-plugin-scan --exclude tutti-plugin-host --exclude tutti-plugin-contract --exclude tutti-plugin-server --all-targets --target x86_64-pc-windows-msvc
cargo clippy --workspace --all-targets --target aarch64-apple-darwin --all-features
cargo clippy --workspace --exclude tutti-plugin --exclude tutti-plugin-scan --exclude tutti-plugin-host --exclude tutti-plugin-contract --exclude tutti-plugin-server --all-targets --target aarch64-apple-darwin
```

`tutti-plugin-scan` and `tutti-plugin-host` need a format feature, and so do the server and `tutti-plugin`, which forward
their own to them; the contract builds the host with all of them. So a workspace run with no feature leaves the five out,
and the scanner, the host and the server with one format are linted by package (`-p`; the scanner and the host are tested
the same way).

`rust-toolchain.toml` pins the toolchain and `Cargo.lock` is committed (`--locked`). Never set
`RUSTFLAGS`; CI does.

## Layering

The plugin layer stands on its own: nothing in it assumes tutti's graph, session or executor sets anything up (thread
marking, denormal mode, scheduling); a call does what it needs or tells the app to. Dependencies point strictly down; the
numbers are an order, lowest first, and not a chain: a crate depends only on the lower crates it names.

A crate knows nothing of the ones above it: no name, flag, enum or module of its own is about its callers, and its rustdoc
names none of them. What a caller needs of a lower crate is added there as what it is, not as what it is for. What two
crates of one level share is a lower crate (`tutti-plugin-wire` is the client's and the server's contract). A README may
point an app to `tutti-plugin`.

0. `tutti-plugin-child`: the Windows calls around a child process that have no safe form: switching off the crash
   dialogs, and letting a child put a window in front. Depends on std and `windows-sys`; used by the scanner, the client and the server.
1. `tutti-plugin-db`: plain records and facts. No binding, no file system, no process, no thread,
   no decision about a scan (blame, retry and cacheability are scan's). Depends on std, and `serde` behind a feature.
2. `tutti-plugin-types`: the values a host and its out-of-process twin exchange (`Error`, `ErrorKind`, `InstanceId`,
   the parameter, port, event, transport and state values, a block's `Process` and `Output`, `Closed` with the plugin's
   log, `Failed` and the counts). Values only: no binding, no file system, no process, no thread, no `unsafe`. What to load (`PluginSource`), who hosts (`Host`, `Notify`) and
   the refusals both hostings answer (`PushError`, `ProcessError`, `Deactivated`) are here, once. Depends
   on db, the value crates of the other repositories (`tutti-units`, `tutti-param`, `tutti-music`, `tutti-buffers`,
   `tutti-midi1`, and `tutti-events`, whose `Timed` times its events), all re-exported, `dpi`, `rgb`, `bitflags`, and `serde` (with `serde_bytes`) behind a feature; never on scan, host, a format binding, IPC, a graph or a UI toolkit.
3. `tutti-plugin-scan`: the scan an app runs and the list of a plugin's presets, `Scanner`, and the child process it
   starts (`run_child`, `started_as_child`), behind per-format features `clap` and `vst3` (at least one, or the crate does not compile).
   Its public API is that and what its signatures name. What a scan decides (what to open, whose fault a crash is, when
   to try again) is in its private `rules` module, pure functions with no process, thread or file-system code; finding
   and opening plugin files (the one walk of the file system), the crash sentinel (files and a private `postcard` frame)
   and the processes are beside it. Presets are found beside them too: a CLAP plugin's by the crawl of its preset
   discovery factory, in the child; an Audio Unit's factory presets by loading it, in the child; VST 3's by reading the headers of the files in the preset folders, with no child.
   Audio Units are in no file: with the `au` feature (beside one of the others) a scan of the standard folders reads the
   system's list of them anew each time, opens none, and gives it to `Database::set_registered`.
   Depends on child, db (with `serde`), types (with `serde`, for `PresetLocation`, the value `load_preset` takes), the
   format bindings (`tutti-clap`, `tutti-vst3`, `tutti-au`, optional), `tutti-rt-main-thread`, `tutti-rt-lock`, `serde`, `walkdir`, `web-time`, on macOS `objc2-foundation` (`au`: the run
   loop a unit is made on), on `tracing` for diagnostics, and on `shared_child` to wait for a
   child and kill it from two threads. It follows the I/O-crate rule: a call blocks only on a child's exit, up to the
   limit the caller sets; it owns and names the thread that waits for each child, and joins it on drop. It has no future
   and no poll form.

4. `tutti-plugin-ump`: Universal MIDI Packets to the events a host pushes, one note id per note, and a plugin's
   output events back to packets. Sans-IO: only `Converter::new` allocates. Depends on `tutti-ump` (from
   `tutti-midi-spec`, its per-note state) and types, and their value crates (`tutti-midi1`, `tutti-units`); never on the
   host, a format binding or scan. Only the host (`au`), `tutti-plugin` and the contract depend on it. `#![forbid(unsafe_code)]`.

5. `tutti-plugin-host`: hosts a plugin in process, one module per format behind the features `clap`, `vst3` and `au` (no default;
   at least one is required, or the crate does not compile; `au` is on macOS alone and does nothing elsewhere), `ara` (off by default, no format of its own:
   ARA on a loaded plugin through `tutti-ara`, with its `clap`, `vst3` and `au` glue for the formats that are on) and `serde`
   forwarding to the value crates.
   Depends on db and types, on the format bindings (`tutti-clap`, `tutti-vst3`, `tutti-au`, optional), on
   `tutti-plugin-ump` (`au`: an Audio Unit's events are packets), on `tutti-ara` (`ara`,
   from the bindings' repository at their revision), on `tutti-rt-main-thread`,
   for the audio path on `tutti-buffers`, `tutti-units`, `tutti-param`, `tutti-rt-metrics`, `tutti-rt-seqlock` (the parameter values' carrier),
   `tutti-events` (an event's place in a block), `tutti-midi1` (the MIDI messages a push tells apart), `tutti-music`
   (a transport's bar position, which the crate re-exports with the other crates whose types its API has),
   `dpi`, `raw-window-handle` and `keyboard-types` (the editor's size, parent window and keys), `web-time` and `bitflags` (the run loop's
   instants and descriptor events), `flush-denormals` and `arrayvec`, and on `tracing`
   (`clap` and `vst3`) for diagnostics; never on scan. `#![forbid(unsafe_code)]`: the bindings are the unsafe edge.
   `Processor::{process, flush, reset}` never allocate, free, lock, wait or log, and the contract runs them under
   `assert_no_alloc`. A step that one call does (a value set, an editor
   opened) is also offered in its parts, as methods of the same types (`Processor::set_value`,
   `Controller::set_controller_value`, `Editor::open_sized`).

6. `tutti-plugin-wire`: the messages the client and the server speak, and a block as it lies in shared memory
   (`block`). Values and their encoding only. Depends on db, types, the value crates, `serde`, `postcard` and `bytemuck`, and behind `ara` on
   `tutti-ara` and `tutti-ipc-exchange`; used by the client and the server alone. `#![forbid(unsafe_code)]`.
7. `tutti-plugin-client`: the app's side of plugins hosted in a server process. Depends on wire, child,
   db and types, the value crates its API names, `tutti-ipc-channel` (with `serde` and `postcard`),
   `tutti-ipc-exchange` (an activation's blocks), `tutti-rt-seqlock` and `tutti-rt-metrics` (the values set for an
   active plugin, to its processor), `tutti-rt-lock`, `bytemuck` and `raw-window-handle` (an editor's parent window), on
   macOS on `tutti-ipc-workgroup` (the workgroup of the app's audio device), and behind `ara`
   on `tutti-ara` (its values) and `tutti-rt-scope`; never on the host or a format binding. Each server has three
   named threads: one reads, one writes, one waits for the exit; each ARA document has threads of its own that read
   the app's audio. No call waits for the server but `spawn`, a
   `Reply`'s waits and `Processor::recv_deadline`, and no drop waits for a hung one. A `Processor`'s methods never
   allocate, free, lock or touch the channel. `#![forbid(unsafe_code)]`.
8. `tutti-plugin-server`: the server, a library and its one-line executable. Depends on wire, types, child, host (the
   features `clap`, `vst3` and `au` forward to it, and `ara` to it and wire, with `tutti-ara`), `tutti-units`, `tutti-param`, `tutti-buffers`,
   `tutti-ipc-channel`, `tutti-ipc-exchange`, `tutti-rt-main-thread`, `tutti-rt-scope`, `tutti-rt-lock`, `bytemuck`,
   `arrayvec` and `raw-window-handle`; for its audio threads on `thread-priority` on unix but macOS, and on macOS on
   `mach2` (their time constraint) and `tutti-ipc-workgroup` (the workgroup they join); and for its main loop and editor windows on the OS bindings: `libc` and `rustix`
   on unix, `x11rb` on Linux, `objc2`, `objc2-app-kit`, `objc2-foundation` and `core-foundation-sys` on macOS,
   `windows-sys` on Windows. Behind `rtkit` (on by default), on Linux alone, it depends on `zbus` and `zruntime`, to ask
   RealtimeKit for the real-time priority that the system refuses. Its main thread is the plugins' main thread; each active plugin has an
   audio thread of its own, which the main thread never waits for while it is in the plugin. `unsafe` is in its private `os`
   module alone.
9. `tutti-plugin`, the workspace's root package (`src/`, `examples/`, `tests/`): the one crate an app depends on. A
   facade: it re-exports the others under one path per name (the values
   both hostings share at its root, the hostings in `in_process` and `server`, `scan`, `ump`, and each crate whose
   types the API has under its name without the `tutti_` prefix, `tutti_ump`'s items being in `ump`) and holds no logic but `ChildProgram`, which makes the app its own child. A type its
   public API names is nameable from it, and what only this repository's crates call is not exported. A new thing an app
   needs goes to the crate that owns it, and there is one way to do it.

`testing/tutti-fault-plugin` (never shipped) is the plugin the scanner's and the server's tests load: a CLAP and VST 3
library that crashes, hangs, exits, prints, reads its input or refuses as its sidecar file says.
`testing/tutti-shared-plugin` (never shipped) is the test plugin the host's contract and the scanner's preset tests open: one library exporting CLAP and
VST 3, and an Audio Unit on macOS, depending on the format headers and `raw-window-handle` (the window of its fake editor) only and on no tutti crate, configured only through its state (a script word) and
read back through the transcript it saves (`tutti_shared_plugin::transcript`). Its preset discovery factory reads the
folder beside the library, `<library path>.presets`, and a CLAP or VST 3 activation waits while the file
`<library path>.activate-gate` is there.

`testing/tutti-plugin-contract` (never shipped, dev-only: nothing under `crates/` depends on it) is the host's contract: every
case against every format, over the test plugin, one `libtest-mimic` trial per (format, case) and one per format
for its gap ratchet. A case calls the host through the wrappers of its `hosting` module, and the modules in
`server_cases` run a second time against a plugin in a server (the crate's `contract-server` example), less those
`server_skips` names with why. It has
no features: it builds the host with `clap`, `vst3`, `au` and `ara`. The Audio Unit's cases run on macOS, over a
version 3 unit that `register_au` registers in the process that loads it, the test's or the server's; what only a version 2 unit does is in the host's own
tests, over Apple's units, and its ARA in `tests/ara`. `tests/ara` is a test binary of its own, over the ARA test
plugin's CLAP and VST 3 shells and its version 2 Audio Unit (`tutti-ara-test-shell`, from `tutti-plugin-formats`), in
process and in a server. A trial that has an Audio Unit in its process runs on the program's main thread.

Types does not depend on scan, nor does the host. A tutti crate from another repository
is named in `[workspace.dependencies]` at the revision the format bindings pin, and CI fails when a tutti crate appears
in the tree twice.

## Features

A feature's `cfg` stands where the feature is chosen (its module, its re-export, its enum variant, a dispatch to that
format's code), never on each item, field, statement or test that follows from it. What one format needs lives in that
format's module. The host takes a `Plugin` apart in `each_format!` alone, over a trait each format implements, and
allows `dead_code` once, at its root, for a build with one format. The contract always builds both formats and has no
format `cfg`.

## Unsafe

Every crate is `#![forbid(unsafe_code)]` (`tutti-plugin-scan` outside its unit tests, which make a `MainThreadMarker`),
except three that are `#![deny(unsafe_code)]` and allow it in their OS calls
alone: `tutti-plugin-child` (the crash-dialog switches and the foreground permission),
`tutti-plugin-server`'s private `os` module (the main loop, thread priority, the immediate exit and the editor windows) and
`testing/tutti-plugin-contract`'s and its `au` module (the editor cases' look at a server's windows, and the test unit's
registration); and the test plugins `testing/tutti-fault-plugin` and
`testing/tutti-shared-plugin` (never shipped), whose C ABI is `unsafe`. Each `unsafe` block states its contract in a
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
- The host's contract is its own crate, `testing/tutti-plugin-contract`, so the server hosting runs the same
  cases. It runs every case against every format with the one test plugin, `testing/tutti-shared-plugin`, which is
  configured only through its state. A case a format cannot pass is a `Gap` that must fail with its text; `gaps = N`
  is a ratchet that only shrinks. Never `#[ignore]`.
- Run tests with `cargo nextest`; integration tests of an area share one binary
  (`tests/<area>/main.rs`, one `mod` per file).

## Style

Plain std Rust: std's names, structs with `pub` fields and `Default` for plain data,
`#[non_exhaustive]` on enums that will grow, hand-written `std::error::Error` impls that keep the
cause, iterators where the habit is. Modules are private and a crate's items are named from its
root. A comment states what the code does and the invariant it holds, in the present tense.

- The layer never works around a binding. A format fact (a table from an SDK header, a conversion
  between the format's values and a shared type in either direction, a rule the spec states) and
  an API shape that forces a workaround (an inverse found by search, two calls always paired, a
  value the caller threads back, information the binding had and dropped) are fixed in
  `tutti-plugin-formats`; this repository takes the new revision and deletes its copy.
- A library reports by value what an app could act on: a skipped item, a refusal or `commit`'s
  error is a `Result`, a field beside the result, or a count, never a `tracing` or `log` event in
  its place. Off the audio thread it may emit `tracing` `debug` and `trace` events for diagnostics
  no app acts on (a best-effort cleanup the next run retries, a fallback it took); it never
  installs a subscriber. A failure inside `Drop` is returned by the explicit call (`close`) and
  the drop itself stays silent.

## Writing docs

Write for an app developer who has never seen this repository, as std's docs do.

- The first sentence says what the item does, in plain words: "Closes the plugin and frees its resources."
- Then what the caller has to know to use it, one fact per sentence. Say "you" and "your app".
- An item people start with has an `# Examples` section with code that compiles. An example does one thing, names its
  values (`BLOCK_SIZE`, not `512` in three places) and says why where the code does not.
- `# Errors` lists each kind and what caused it. Details most readers do not need, and what differs between CLAP and
  VST 3, come last, under `# Details` or `# Format details`.
- No words that only make sense inside this repository: "the layer", "binding", "the twin", "main side". Do not describe
  an item only by comparing it with another one.
- Do not promise what no test checks.
- What a hosting cannot do is stated once, in the `limits` module of `tutti-plugin-host` or `tutti-plugin-client`;
  other docs link to it. A change that adds or removes a limit edits that list.
