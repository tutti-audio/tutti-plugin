//! Two small calls for running plugins in a second process, which matter on Windows only.
//!
//! A second process that runs plugins should crash without a dialog, and should be able to put a
//! plugin's window in front. This crate does both. It is used by `tutti-plugin`'s scanner, client
//! and server. An app has no need for it: use
//! [`tutti-plugin`](https://github.com/tutti-audio/tutti-plugin).
//!
//! # Examples
//!
//! The parent allows its child to come to the front, and the child switches the dialogs off:
//!
//! ```no_run
//! use std::process::Command;
//!
//! let child = Command::new("my-plugin-process").spawn()?;
//! tutti_plugin_child::allow_foreground(child.id()); // in the parent
//! tutti_plugin_child::suppress_error_ui(); // first thing in the child
//! # Ok::<(), std::io::Error>(())
//! ```
//!
//! # Platform-specific behavior
//!
//! On Windows these call `SetErrorMode`, `WerSetFlags` and `AllowSetForegroundWindow`. Other
//! systems need neither, and both functions do nothing there.
//!
//! Every `unsafe` block of the crate is in its private `os` module.

#![deny(unsafe_code)]

#[cfg_attr(windows, path = "os_windows.rs")]
#[cfg_attr(not(windows), path = "os_other.rs")]
mod os;

/// Switches off the dialogs that a crash or a failed load opens in this process.
///
/// A process that dies then does not wait for a click. On Windows there is no critical-error box,
/// fault box or open-file box, and no Windows Error Reporting window.
///
/// Other systems have nothing to switch off for a process with no window and no terminal. On macOS
/// a crashing child makes ReportCrash write a report to the user's crash-report folder; it shows no
/// dialog for a process that is not an app with windows, and there is no per-process setting that
/// suppresses even the report.
///
/// # Examples
///
/// ```no_run
/// // First thing in a process that is about to load a plugin.
/// tutti_plugin_child::suppress_error_ui();
/// ```
pub fn suppress_error_ui() {
    os::suppress_error_ui();
}

/// Lets the process `id` put a window of its own in front, if this process may do so.
///
/// On Windows the foreground process, as it is while its user acts on it, hands that to one other
/// process until the user's next input (`AllowSetForegroundWindow`). A refusal is not reported.
/// Other systems have no such permission to give.
///
/// # Examples
///
/// ```no_run
/// # fn example(child: &std::process::Child) {
/// // While your user is clicking in your app, before you ask the child to open a window.
/// tutti_plugin_child::allow_foreground(child.id());
/// # }
/// ```
pub fn allow_foreground(id: u32) {
    os::allow_foreground(id);
}
