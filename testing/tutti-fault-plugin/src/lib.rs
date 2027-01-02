//! A plugin of both formats that misbehaves on command, to test that the scanner and the plugin server's client
//! survive what plugins do.
//!
//! One library exports a CLAP entry (`clap_entry`) and a VST 3 module (`ModuleEntry`, `ModuleExit` and
//! `GetPluginFactory`; `bundleEntry` and `bundleExit` on macOS, `InitDll` and `ExitDll` on Windows). It lists one
//! plugin, `tutti.fault` in CLAP and one audio effect class in VST 3. It creates an instance in the modes about
//! `process` alone, and then in CLAP alone.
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
//! `close-fd-0` (Unix), `print` (a line on standard output and one on standard error), `print-and-hang`,
//! `read-stdin` (to its end, then enters) and `fork-and-linger(PATH)` (Unix: a forked copy of the process lives until
//! the file exists or its folder is gone, holding what the process held, and the module enters; on Windows a process of
//! its own that lasts a minute), and `fork-and-escape(PATH)` (the same, in a session of its own, out of reach of the process's group).
//! `count-sockets(PATH)` writes how many sockets the process holds to a file of the folder, named by its id, and enters.
//!
//! In what the factory lists: `duplicate-id` (the one plugin twice) and `empty` (no plugin).
//!
//! At the module's exit: `hang-in-deinit` and `crash-in-deinit`.
//!
//! When the class that says what the plugin replaces is made (VST 3): `hang-in-compat` and `crash-in-compat`.
//!
//! In `process`, of an instance with one mono output and one note output: `segfault-in-process`, `workgroup-in-process`
//! (macOS: writes ones to its output when its thread is in an audio workgroup, and zeros when it is not), and
//! `wait-in-process(PATH)` (blocks until the file exists, then writes a note on at frame 0 and ones to its output; entering
//! the block makes the file `PATH` with the extension `entered`,
//! its destroy makes the file `PATH` with the extension `destroyed`).
#![allow(
    unsafe_code,
    reason = "a plugin is a C ABI: the library exports raw entry points, and its modes crash the process"
)]

mod clap;
mod mode;
mod os;
mod process;
mod vst3;
#[cfg_attr(not(target_os = "macos"), path = "no_workgroup.rs")]
mod workgroup;

pub use mode::Mode;
#[cfg(target_os = "macos")]
pub use workgroup::new_workgroup;
