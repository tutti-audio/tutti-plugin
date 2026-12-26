# Contributing to tutti-plugin

An app depends on `tutti-plugin`, the package at the root of this repository. The crates under
`crates/` are what it is made of. [`CLAUDE.md`](CLAUDE.md) has the rules: what belongs in which
crate, what depends on what, how to write docs and tests, and every command CI runs.

## Checks

The toolchain is pinned in `rust-toolchain.toml` and `Cargo.lock` is committed.

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features --locked
cargo deny check
```

Some crates are linted and tested with one format at a time as well, since a workspace run turns
every feature on. [`ci.yml`](.github/workflows/ci.yml) lists those runs.

## Testing

```bash
cargo build -p tutti-clap-test-plugin -p tutti-vst3-test-plugin --all-targets   # the libraries `describe`'s tests open
cargo build -p tutti-fault-plugin                                                # the library the scanner's and server's tests open
cargo build -p tutti-shared-plugin                                               # the test plugin of the contract, scanner and server tests
cargo build -p tutti-ara-test-shell --lib --examples                             # the ARA plugin the contract's ARA tests open, and on macOS its server
cargo nextest run --workspace --all-features   # not `cargo test`: nextest isolates each test
cargo test --workspace --all-features --doc    # nextest does not run doctests
```

A missing plugin library fails the tests; it never skips them. Run the same with and without `--all-features`, and with
`--features clap` and `--features vst3` alone. [`ci.yml`](.github/workflows/ci.yml) has the full list CI
runs.

## Dependencies

The other tutti-audio repositories are git dependencies, pinned by revision. The dependency tree
has one revision of each, or their types do not match, and CI fails when a tutti crate appears
twice.
