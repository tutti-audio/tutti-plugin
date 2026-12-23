//! A job object that ends its processes when it is closed.

#![expect(
    unsafe_code,
    reason = "job objects, error modes and the foreground are Win32 calls with no safe form"
)]

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, ExitStatus};
use std::ptr;

use windows_sys::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
};
use windows_sys::Win32::System::ErrorReporting::{WER_FAULT_REPORTING_NO_UI, WerSetFlags};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetCurrentProcess, TerminateProcess,
};
use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

#[derive(Debug)]
pub(crate) struct Group {
    job: OwnedHandle,
    /// The child's process id.
    child: u32,
}

impl Group {
    pub(crate) fn spawn(command: &mut Command) -> io::Result<(Child, Group)> {
        let mut group = Group::new()?;
        let mut child = command.creation_flags(CREATE_NO_WINDOW).spawn()?;
        // SAFETY: both handles are open and owned here.
        let assigned = unsafe {
            AssignProcessToJobObject(
                group.job.as_raw_handle().cast(),
                child.as_raw_handle().cast(),
            )
        };
        if assigned == 0 {
            let error = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        group.child = child.id();
        Ok((child, group))
    }

    fn new() -> io::Result<Group> {
        // SAFETY: no security attributes and no name.
        let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a handle the call just returned, owned by nobody else.
        let job = unsafe { OwnedHandle::from_raw_handle(job.cast()) };
        // SAFETY: plain data; all zeros is a valid value.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: an open job, and a structure of the class named with its size.
        let set = unsafe {
            SetInformationJobObject(
                job.as_raw_handle().cast(),
                JobObjectExtendedLimitInformation,
                ptr::from_ref(&limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if set == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Group { job, child: 0 })
    }

    pub(crate) fn kill(&self) {
        // SAFETY: an open job handle.
        unsafe { TerminateJobObject(self.job.as_raw_handle().cast(), 1) };
    }

    pub(crate) fn allow_foreground(&self) {
        // SAFETY: takes a process id and no pointer; the call is refused for a process that may not give it.
        unsafe { AllowSetForegroundWindow(self.child) };
    }

    pub(crate) fn wait(&self, child: &mut Child) -> io::Result<ExitStatus> {
        let status = child.wait();
        self.kill();
        status
    }
}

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

pub(crate) fn exit_now(code: i32) -> ! {
    // SAFETY: the pseudo handle of this process, which it may always terminate.
    unsafe { TerminateProcess(GetCurrentProcess(), code as u32) };
    std::process::abort()
}
