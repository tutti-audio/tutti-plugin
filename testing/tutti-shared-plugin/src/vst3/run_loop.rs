//! `IRunLoop`: what a trigger registers with the host's run loop, and the handlers that record each callback.

use std::sync::Arc;
use std::sync::atomic::{AtomicPtr, Ordering};

use tutti_vst3_sys::Steinberg::FUnknown;
use tutti_vst3_sys::Steinberg::Linux::{
    IEventHandler, IEventHandlerTrait, IRunLoop, IRunLoopTrait, ITimerHandler, ITimerHandlerTrait,
};
use tutti_vst3_sys::Steinberg::Vst::IComponentHandler;
use tutti_vst3_sys::{Class, ComPtr, ComRef, ComWrapper, Interface};

use super::notices;
use super::view::Window;
use crate::core::run_loop::{FIRST_FD, FRAME_FD, PERIODS, SECOND_FD, Step};
use crate::core::{Core, trigger};
use crate::transcript::Kind;

/// What the controller and its handlers share: the host context and the handlers made, one a slot. A registration is
/// named by its handler, so a slot's is made once and its reference kept until the controller ends.
#[derive(Default)]
struct Shared {
    /// The host context the controller was initialized with, which the host keeps alive until `terminate`.
    context: AtomicPtr<FUnknown>,
    /// The component handler, as it was at the last registration.
    handler: AtomicPtr<IComponentHandler>,
    timers: [AtomicPtr<ITimerHandler>; 3],
    events: [AtomicPtr<IEventHandler>; 3],
}

/// The controller's side of the run loop.
#[derive(Default)]
pub(super) struct RunLoop(Arc<Shared>);

struct Timer {
    core: Arc<Core>,
    shared: Arc<Shared>,
    slot: u32,
}

impl Class for Timer {
    type Interfaces = (ITimerHandler,);
}

impl ITimerHandlerTrait for Timer {
    unsafe fn onTimer(&self) {
        self.core.note(Kind::TimerCalled, self.slot, 0.0);
        let step = self.core.timer_step(self.slot);
        let gone = match step {
            Step::Nothing => return,
            Step::UnregisterOther => 1,
            Step::Unregister | Step::Done => self.slot as usize,
        };
        let gone = self.shared.timers[gone].load(Ordering::Acquire);
        let context = self.shared.context.load(Ordering::Acquire);
        // SAFETY: the context is null or live, and `onTimer` runs on the main thread.
        if let Some(run_loop) = unsafe { run_loop_of(context) } {
            // SAFETY: the run loop is live, and `gone` is null or a handler the list keeps.
            unsafe { run_loop.unregisterTimer(gone) };
        }
        if step == Step::Done {
            self.shared.dirty();
        }
    }
}

struct Events {
    core: Arc<Core>,
    shared: Arc<Shared>,
    slot: u32,
}

impl Class for Events {
    type Interfaces = (IEventHandler,);
}

impl IEventHandlerTrait for Events {
    unsafe fn onFDIsSet(&self, fd: i32) {
        let (record, step) = self.core.fd_step();
        if record {
            self.core
                .note(Kind::FdCalled, fd.cast_unsigned(), f64::from(self.slot));
        }
        if step != Step::Done {
            return;
        }
        let gone = self.shared.events[self.slot as usize].load(Ordering::Acquire);
        let context = self.shared.context.load(Ordering::Acquire);
        // SAFETY: the context is null or live, and `onFDIsSet` runs on the main thread.
        if let Some(run_loop) = unsafe { run_loop_of(context) } {
            // SAFETY: the run loop is live, and `gone` is a handler the list keeps.
            unsafe { run_loop.unregisterEventHandler(gone) };
        }
        self.shared.dirty();
    }
}

impl Shared {
    /// Marks the state dirty, from a callback, which runs on the main thread.
    fn dirty(&self) {
        // SAFETY: the handler is null or the live one the host set, on the main thread.
        unsafe { notices::tell(self.handler.load(Ordering::Acquire), trigger::DIRTY) };
    }
}

/// The run loop `unknown` answers for, if any.
///
/// # Safety
///
/// `unknown` is null or a live object of the host's.
unsafe fn run_loop_of(unknown: *mut FUnknown) -> Option<ComPtr<IRunLoop>> {
    // SAFETY: the caller's contract.
    unsafe { ComRef::from_raw(unknown) }?.cast::<IRunLoop>()
}

/// The handler in `slot`, made by `new` the first time; the slot keeps its reference.
fn kept<I: Interface>(slot: &AtomicPtr<I>, new: impl FnOnce() -> ComPtr<I>) -> *mut I {
    let mut found = slot.load(Ordering::Acquire);
    if found.is_null() {
        found = new().into_raw();
        slot.store(found, Ordering::Release);
    }
    found
}

/// Releases the reference a slot keeps.
fn release<I: Interface>(slot: &AtomicPtr<I>) {
    let found = slot.swap(std::ptr::null_mut(), Ordering::AcqRel);
    // SAFETY: a non-null pointer in a slot is a reference `kept` took and nothing has released.
    drop(unsafe { ComPtr::from_raw(found) });
}

impl RunLoop {
    pub(super) fn set_context(&self, context: *mut FUnknown) {
        self.0.context.store(context, Ordering::Release);
    }

    /// Releases the handlers, which refer back to their list, and forgets the context.
    pub(super) fn forget(&self) {
        self.0
            .context
            .store(std::ptr::null_mut(), Ordering::Release);
        self.0
            .handler
            .store(std::ptr::null_mut(), Ordering::Release);
        self.0.timers.iter().for_each(release);
        self.0.events.iter().for_each(release);
    }

    fn timer(&self, core: &Arc<Core>, slot: u32) -> *mut ITimerHandler {
        kept(&self.0.timers[slot as usize], || {
            ComWrapper::new(Timer {
                core: Arc::clone(core),
                shared: Arc::clone(&self.0),
                slot,
            })
            .to_com_ptr::<ITimerHandler>()
            .expect("the class lists the interface")
        })
    }

    fn events(&self, core: &Arc<Core>, slot: u32) -> *mut IEventHandler {
        kept(&self.0.events[slot as usize], || {
            ComWrapper::new(Events {
                core: Arc::clone(core),
                shared: Arc::clone(&self.0),
                slot,
            })
            .to_com_ptr::<IEventHandler>()
            .expect("the class lists the interface")
        })
    }

    /// Makes the registrations the trigger `told` names, on the main thread. A host without `IRunLoop` is not asked.
    pub(super) fn ask(
        &self,
        core: &Arc<Core>,
        window: &Window,
        handler: *mut IComponentHandler,
        told: u8,
    ) {
        self.0.handler.store(handler, Ordering::Release);
        let unknown = if told == trigger::FRAME_RUN_LOOP {
            window.frame().cast::<FUnknown>()
        } else {
            self.0.context.load(Ordering::Acquire)
        };
        // SAFETY: the frame and the context are null or live: the host keeps both while the plugin has them.
        let Some(run_loop) = (unsafe { run_loop_of(unknown) }) else {
            return;
        };
        let register_timer = |slot: u32, period: u32| {
            let handler = self.timer(core, slot);
            // SAFETY: the host's run loop and the plugin's handler are live.
            unsafe { run_loop.registerTimer(handler, u64::from(period)) };
        };
        let register_fd = |slot: u32, fd: i32| {
            let handler = self.events(core, slot);
            // SAFETY: as above.
            unsafe { run_loop.registerEventHandler(handler, fd) };
        };
        match told {
            trigger::TIMER => register_timer(0, PERIODS[0]),
            trigger::SECOND_TIMER => register_timer(1, PERIODS[1]),
            trigger::TIMER_KILLER => {
                register_timer(0, PERIODS[0]);
                register_timer(1, PERIODS[0]);
            }
            trigger::TIMERS_OFF => {
                for slot in &self.0.timers[..2] {
                    // SAFETY: as above; a slot with no handler is null, which the host refuses.
                    unsafe { run_loop.unregisterTimer(slot.load(Ordering::Acquire)) };
                }
            }
            trigger::FDS => {
                register_fd(0, FIRST_FD);
                register_fd(1, SECOND_FD);
                register_fd(1, FIRST_FD);
            }
            trigger::TIMER_DIRTY => {
                core.start_run_loop();
                register_timer(0, PERIODS[0]);
            }
            trigger::FD_LATER | trigger::FD_STUCK => {
                core.start_run_loop();
                let Some(fd) = core.open_pipe() else {
                    return;
                };
                if told == trigger::FD_LATER {
                    register_timer(0, PERIODS[0]);
                } else {
                    core.stick_pipe();
                }
                register_fd(0, fd);
            }
            trigger::FDS_OFF => {
                for slot in &self.0.events[..2] {
                    // SAFETY: as above.
                    unsafe { run_loop.unregisterEventHandler(slot.load(Ordering::Acquire)) };
                }
            }
            trigger::FRAME_RUN_LOOP => {
                register_timer(2, PERIODS[2]);
                register_fd(2, FRAME_FD);
            }
            _ => {}
        }
    }
}
