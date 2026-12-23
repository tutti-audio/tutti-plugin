//! The main loop over `MsgWaitForMultipleObjectsEx`: the wake's event, a timer for the wait's end, and the thread's
//! window messages, which it dispatches, so that a plugin's windows, `WM_TIMER`s and COM calls are served.

use std::convert::Infallible;
use std::io;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::ptr;
use std::sync::Arc;

use tutti_plugin_host::RunLoop;
use tutti_plugin_host::web_time::Instant;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Ole::OleInitialize;
use windows_sys::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, GetCurrentProcess,
    INFINITE, SetEvent, SetWaitableTimer, TIMER_ALL_ACCESS, TerminateProcess,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
    PeekMessageW, QS_ALLINPUT, TranslateMessage,
};

use crate::os::{Served, Woken, served};

mod priority;
mod window;

pub(crate) use priority::realtime;
pub(crate) use window::{Window, Windows};

/// Windows wants nothing around a pass.
pub(crate) fn pool<R>(pass: impl FnOnce() -> R) -> R {
    pass()
}

/// The most messages one wait dispatches, so that a plugin that posts them without end does not keep the thread from
/// the rest. What is left ends the next wait at once.
const MESSAGES: usize = 100;

/// Windows has no descriptors to watch.
pub(crate) type Descriptor = Infallible;

pub(crate) fn watch<K>(_: &mut RunLoop<'_>, _: K, _: &mut Vec<(K, Descriptor)>) {}

pub(crate) fn tell<K>(_: &mut RunLoop<'_>, _: &K, _: &[(K, Descriptor)]) -> bool {
    false
}

/// Ends the main loop's wait.
#[derive(Clone)]
pub(crate) struct Waker(Arc<OwnedHandle>);

impl Waker {
    pub(crate) fn wake(&self) {
        // SAFETY: the event is live while this handle to it is. An event that is set stays set until a wait takes it.
        unsafe { SetEvent(raw(&self.0)) };
    }
}

pub(crate) struct MainLoop {
    wake: Arc<OwnedHandle>,
    /// Ends a wait at its instant to under a millisecond; `None` before Windows 10 1803, where the wait's own timeout
    /// does, on the system's tick.
    timer: Option<OwnedHandle>,
}

impl MainLoop {
    /// Also says that the process reads each display's DPI itself, as a plugin's editor in it is told the scale
    /// (`set_scale`, `setContentScaleFactor`), and makes the thread a single-threaded apartment with OLE, which plugins
    /// expect of a host's main thread, as the VST 3 SDK's sample host does with `CoInitialize` and its module loader
    /// with `OleInitialize`. It is not undone: the process ends with plugins that may still use it.
    pub(crate) fn new() -> io::Result<(MainLoop, Waker)> {
        // Refused when the executable's manifest has said it already, which then stands.
        // SAFETY: a value of the system's, taken by the process before it has a window.
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        // SAFETY: the argument is reserved and must be null.
        let ole = unsafe { OleInitialize(ptr::null()) };
        if ole < 0 {
            return Err(io::Error::from_raw_os_error(ole));
        }
        // SAFETY: no security attributes and no name; an auto-reset event, not set.
        let event = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
        let wake = Arc::new(owned(event).ok_or_else(io::Error::last_os_error)?);
        // SAFETY: no security attributes and no name; a synchronization timer.
        let timer = unsafe {
            CreateWaitableTimerExW(
                ptr::null(),
                ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        };
        let main_loop = MainLoop {
            wake: Arc::clone(&wake),
            timer: owned(timer),
        };
        Ok((main_loop, Waker(wake)))
    }

    pub(crate) fn wait<K: Copy>(
        &mut self,
        until: Option<Instant>,
        _: &[(K, Descriptor)],
        served: &mut dyn Served,
    ) -> Woken<K> {
        let mut handles = [raw(&self.wake), ptr::null_mut()];
        let mut count = 1;
        let mut timeout = INFINITE;
        if let Some(until) = until {
            let left = until.saturating_duration_since(Instant::now());
            match &self.timer {
                Some(timer) if !left.is_zero() && arm(timer, left.as_nanos()) => {
                    handles[1] = raw(timer);
                    count = 2;
                }
                _ => {
                    // Rounded up, and short of `INFINITE`.
                    let millis = left.as_nanos().div_ceil(1_000_000);
                    timeout = u32::try_from(millis)
                        .unwrap_or(INFINITE - 1)
                        .min(INFINITE - 1);
                }
            }
        }
        // SAFETY: the first `count` handles are live. `MWMO_INPUTAVAILABLE` also ends the wait for input that an
        // earlier look at the queue saw and left.
        served::during(served, || {
            // SAFETY: as above. A sent message is handled inside the wait.
            unsafe {
                MsgWaitForMultipleObjectsEx(
                    count,
                    handles.as_ptr(),
                    timeout,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            };
            // The wait's result is not asked what there is: a message can have come beside the wake, and a sent one is
            // handled inside the look at the queue, which does not say so.
            pump();
        });
        Woken {
            ready: Vec::new(),
            called: true,
        }
    }
}

/// Dispatches what is in the thread's message queue, [`MESSAGES`] at most.
fn pump() {
    // SAFETY: `MSG` is a plain C struct, for which zeroes are a value.
    let mut message: MSG = unsafe { std::mem::zeroed() };
    for _ in 0..MESSAGES {
        // SAFETY: `message` is writable; a null window takes every message of the thread.
        if unsafe { PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_REMOVE) } == 0 {
            break;
        }
        // SAFETY: the message `PeekMessageW` just wrote. A `WM_QUIT` a plugin posted is dispatched to nothing: the
        // server ends when its client does.
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

/// Has `timer` fire `nanos` from now.
fn arm(timer: &OwnedHandle, nanos: u128) -> bool {
    // In units of 100 ns, negative for a time from now, and rounded up.
    let due = -i64::try_from(nanos.div_ceil(100)).unwrap_or(i64::MAX);
    // SAFETY: the timer is live, `due` is read during the call, and there is no completion routine.
    unsafe { SetWaitableTimer(raw(timer), &due, 0, None, ptr::null(), 0) != 0 }
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    handle.as_raw_handle().cast()
}

fn owned(handle: HANDLE) -> Option<OwnedHandle> {
    // SAFETY: a non-null handle from a create call is new, and nothing else owns it.
    (!handle.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(handle.cast()) })
}

pub(crate) fn exit_now(code: i32) -> ! {
    // SAFETY: the pseudo handle of this process, which it may always terminate.
    unsafe { TerminateProcess(GetCurrentProcess(), code as u32) };
    std::process::abort()
}

#[cfg(test)]
mod tests;
