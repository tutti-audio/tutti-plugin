//! The child's edge with the OS: the settings that keep a crash from opening a dialog, and a private descriptor
//! for the watcher.
//!
//! The only `unsafe` code of the package is here, on Windows, in `suppress_error_ui`.

use std::fs::File;
use std::io;

/// Switches off the dialogs a crash or a failed load opens, so a probe that dies does not wait for a click: no
/// critical-error box, no fault box, no open-file box, and no Windows Error Reporting window.
///
/// Other systems have nothing to switch off for a process with no window and no terminal. On macOS a crashing child
/// makes ReportCrash write a report to the user's crash-report folder; it shows no dialog for a process that is not
/// an app with windows, and there is no per-process setting that suppresses even the report (the dialog and the
/// reporter are the user's own settings, which a probe has no business changing). The child's standard streams are
/// null and it has no terminal. A crash can keep the process alive for some seconds while the report is written,
/// and then the parent's limit ends it: such a crash reads as a timeout, a suspect either way.
#[cfg_attr(
    windows,
    expect(
        unsafe_code,
        reason = "SetErrorMode and WerSetFlags are Win32 calls with no safe form"
    )
)]
pub(crate) fn suppress_error_ui() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
        };
        use windows_sys::Win32::System::ErrorReporting::{WER_FAULT_REPORTING_NO_UI, WerSetFlags};

        // SAFETY: `SetErrorMode` takes flags and no pointer; it changes the process's own error mode.
        unsafe {
            SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
        }
        // SAFETY: `WerSetFlags` takes flags and no pointer; it changes the process's own reporting flags. A failure
        // leaves the dialogs on, which costs a click and nothing else.
        unsafe {
            WerSetFlags(WER_FAULT_REPORTING_NO_UI);
        }
    }
}

/// A duplicate of standard input that nothing else can close.
pub(crate) fn private_stdin() -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        Ok(File::from(io::stdin().as_fd().try_clone_to_owned()?))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        Ok(File::from(io::stdin().as_handle().try_clone_to_owned()?))
    }
}
