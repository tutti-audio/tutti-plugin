//! The Windows calls around a child process that runs plugins which have no safe form.
//!
//! - For the child: [`suppress_error_ui`], so that a crash ends the process instead of waiting for a click.
//! - For the parent: [`allow_foreground`], so that the child can put a window in front.
//!
//! Other systems need neither, and both do nothing there. Every `unsafe` block of the crate is in its private `os`
//! module.

#![deny(unsafe_code)]

#[cfg_attr(windows, path = "os_windows.rs")]
#[cfg_attr(not(windows), path = "os_other.rs")]
mod os;

/// Switches off, for this process, the dialogs a crash or a failed load opens, so that a process that dies does not
/// wait for a click: no critical-error box, no fault box, no open-file box, and no Windows Error Reporting window.
///
/// Other systems have nothing to switch off for a process with no window and no terminal. On macOS a crashing child
/// makes ReportCrash write a report to the user's crash-report folder; it shows no dialog for a process that is not
/// an app with windows, and there is no per-process setting that suppresses even the report.
pub fn suppress_error_ui() {
    os::suppress_error_ui();
}

/// Lets the process `id` put a window of its own in front, when this process may: on Windows the foreground process,
/// as it is while its user acts on it, hands that to one other process until the user's next input
/// (`AllowSetForegroundWindow`). A refusal is not reported. Other systems have no such permission to give.
pub fn allow_foreground(id: u32) {
    os::allow_foreground(id);
}
