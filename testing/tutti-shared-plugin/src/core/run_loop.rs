//! What both shells register with a host's run loop, and what its callbacks do.

use super::{Core, trigger};

/// The periods of the timers, in milliseconds: slot 0's, slot 1's and the frame's.
pub(crate) const PERIODS: [u32; 3] = [30, 70, 50];

/// The descriptors. They name nothing: a host only hands them back.
pub(crate) const FIRST_FD: i32 = 901;
pub(crate) const SECOND_FD: i32 = 902;
pub(crate) const FRAME_FD: i32 = 903;

/// What a callback does besides its record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Nothing,
    /// Slot 0's timer unregisters slot 1's.
    UnregisterOther,
    /// What called unregisters itself.
    Unregister,
    /// Marks the state dirty, and unregisters what called.
    Done,
}

/// The pipe of the triggers that need a descriptor that can be ready, and what their callbacks have seen.
#[derive(Debug, Default)]
pub(crate) struct Live {
    pipe: Option<pipe::Pipe>,
    timer_calls: u32,
    /// A pipe was registered that is never read, so its callback does not stop.
    stuck: bool,
    fd_recorded: bool,
}

impl Core {
    /// Begins a trigger's counts.
    pub(crate) fn start_run_loop(&self) {
        self.lock().live.timer_calls = 0;
    }

    /// What the timer of `slot` does when called.
    pub(crate) fn timer_step(&self, slot: u32) -> Step {
        let told = self.trigger();
        if slot != 0 {
            return Step::Nothing;
        }
        match told {
            trigger::TIMER_KILLER => Step::UnregisterOther,
            trigger::TIMER_DIRTY => {
                let mut inner = self.lock();
                inner.live.timer_calls += 1;
                if inner.live.timer_calls == 3 {
                    Step::Done
                } else {
                    Step::Nothing
                }
            }
            trigger::FD_LATER => {
                self.write_pipe();
                Step::Unregister
            }
            _ => Step::Nothing,
        }
    }

    /// Whether this call of a descriptor's callback is recorded, and what it does.
    pub(crate) fn fd_step(&self) -> (bool, Step) {
        let told = self.trigger();
        let mut inner = self.lock();
        if inner.live.stuck {
            let first = !std::mem::replace(&mut inner.live.fd_recorded, true);
            return (first, Step::Nothing);
        }
        match told {
            trigger::FD_LATER => (true, Step::Done),
            _ => (true, Step::Nothing),
        }
    }

    /// The pipe is from now on readable for good.
    pub(crate) fn stick_pipe(&self) {
        self.write_pipe();
        self.lock().live.stuck = true;
    }
}

/// A pipe of the plugin's own, so that a registered descriptor can be ready.
#[cfg(unix)]
mod pipe {
    use std::io::{PipeReader, PipeWriter, Write as _};
    use std::os::fd::AsRawFd as _;

    use super::Core;

    pub(super) type Pipe = (PipeReader, PipeWriter);

    impl Core {
        /// A new pipe's read end, which the object keeps with the write end until it ends.
        pub(crate) fn open_pipe(&self) -> Option<i32> {
            let pipe = std::io::pipe().ok()?;
            let fd = pipe.0.as_raw_fd();
            self.lock().live.pipe = Some(pipe);
            Some(fd)
        }

        pub(crate) fn write_pipe(&self) {
            if let Some((_, writer)) = &mut self.lock().live.pipe {
                let _ = writer.write_all(&[1]);
            }
        }
    }
}

/// There are no descriptors here.
#[cfg(not(unix))]
mod pipe {
    use super::Core;

    pub(super) type Pipe = std::convert::Infallible;

    impl Core {
        pub(crate) fn open_pipe(&self) -> Option<i32> {
            // Never one.
            self.lock().live.pipe.map(|never| match never {})
        }

        pub(crate) fn write_pipe(&self) {}
    }
}
