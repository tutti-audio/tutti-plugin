//! The Win32 calls.

#![expect(
    unsafe_code,
    reason = "error modes and the foreground are Win32 calls with no safe form"
)]

use windows_sys::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
};
use windows_sys::Win32::System::ErrorReporting::{WER_FAULT_REPORTING_NO_UI, WerSetFlags};
use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

pub(crate) fn suppress_error_ui() {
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

pub(crate) fn allow_foreground(id: u32) {
    // SAFETY: takes a process id and no pointer; the call is refused for a process that may not give it.
    unsafe { AllowSetForegroundWindow(id) };
}
