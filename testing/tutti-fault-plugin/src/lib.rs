//! A plugin of both formats that misbehaves on command, to test that the probe survives what plugins do.
//!
//! One library exports a CLAP entry (`clap_entry`) and a VST 3 module (`ModuleEntry`, `ModuleExit` and
//! `GetPluginFactory`; `bundleEntry` and `bundleExit` on macOS, `InitDll` and `ExitDll` on Windows). It lists one
//! plugin, `tutti.fault` in CLAP and one audio effect class in VST 3, and creates no instance.
//!
//! What it does is written in a file beside the library, `<library path>.fault`, which the library reads when its
//! module is entered: the plugin has no environment variable and no global switch, so a test copies the library
//! to a path of its own and writes the sidecar next to it. A missing sidecar, or one that reads as no
//! mode, makes the module refuse to enter: a test that forgot to script the plugin fails.
//!
//! # Modes
//!
//! At the module's entry: `ok`, `segfault`, `abort`, `exit(N)`, `hang`, `refuse`, `slow(MS)` (sleeps, then enters),
//! `wait-for-file(PATH)` (blocks until the file exists: the test, not a delay, releases it), `sigkill-self` and
//! `close-fd-0` (Unix), and `fork-and-linger(PATH)` (Unix: a forked copy of the process lives until the file
//! exists, holding what the process held, and the module enters).
//!
//! In what the factory lists: `duplicate-id` (the one plugin twice) and `empty` (no plugin).
//!
//! At the module's exit: `hang-in-deinit` and `crash-in-deinit`.
#![allow(
    unsafe_code,
    reason = "a plugin is a C ABI: the library exports raw entry points, and its modes crash the process"
)]

mod clap;
mod mode;
mod os;
mod vst3;

pub use mode::Mode;
