//! Real-time priority on Windows. The `block_times` example includes this file too.

use std::io;
use std::time::Duration;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, GetCurrentThread,
    SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows_sys::w;

/// The calling thread's real-time priority, to drop on that thread once it has done its work.
pub(crate) struct Realtime {
    /// The thread's registration with the multimedia scheduler; `None` where the thread has a
    /// priority of its own instead, which ends with it.
    registration: Option<HANDLE>,
}

impl Drop for Realtime {
    fn drop(&mut self) {
        if let Some(registration) = self.registration {
            // SAFETY: a registration of this thread's, as the handle keeps the guard from being sent to another, and
            // undone here alone.
            unsafe { AvRevertMmThreadCharacteristics(registration) };
        }
    }
}

/// Registers the calling thread with the multimedia class scheduler as "Pro Audio", as Windows
/// wants of audio threads. Where that is refused the thread gets the highest priority of its
/// process's class: the scheduler takes 32 threads of a process, and may be off. The system asks no
/// period of it.
pub(crate) fn realtime(_period: Duration) -> io::Result<Realtime> {
    let mut group = 0;
    // SAFETY: a NUL-terminated name, and 0 to ask for a group of its own, whose number is written to a live local.
    let registration = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut group) };
    if !registration.is_null() {
        return Ok(Realtime {
            registration: Some(registration),
        });
    }
    // SAFETY: the pseudo handle of the calling thread is always valid.
    if unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Realtime { registration: None })
}
