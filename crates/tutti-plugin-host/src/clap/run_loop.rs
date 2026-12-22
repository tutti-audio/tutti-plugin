//! CLAP's run loop: `clap.timer-support`, which the binding schedules, and `clap.posix-fd-support`.

#[cfg(unix)]
use std::os::fd::RawFd;

#[cfg(unix)]
use tutti_clap::PosixFdFlags;
use tutti_clap::{Main, Plugin};
use web_time::Instant;

#[cfg(unix)]
use crate::FdEvents;
use crate::run_loop::RunLoopBinding;

/// Each event of the layer's and CLAP's flag for it.
#[cfg(unix)]
const EVENTS: [(FdEvents, PosixFdFlags); 3] = [
    (FdEvents::READ, PosixFdFlags::READ),
    (FdEvents::WRITE, PosixFdFlags::WRITE),
    (FdEvents::ERROR, PosixFdFlags::ERROR),
];

impl<S: Main> RunLoopBinding for Plugin<S> {
    fn deadline(&mut self) -> Option<Instant> {
        self.timers().deadline()
    }

    fn poll(&mut self, now: Instant) {
        self.poll_timers(now);
    }

    #[cfg(unix)]
    fn fds(&mut self) -> Vec<(RawFd, FdEvents)> {
        // Named by path: the trait's own method is found first by method syntax.
        Plugin::fds(self)
            .iter()
            .map(|&(fd, flags)| {
                let events = EVENTS
                    .iter()
                    .filter(|&&(_, flag)| flags.contains(flag))
                    .map(|&(event, _)| event)
                    .collect();
                (fd, events)
            })
            .collect()
    }

    #[cfg(unix)]
    fn fd_ready(&mut self, fd: RawFd, events: FdEvents) {
        let flags = EVENTS
            .iter()
            .filter(|&&(event, _)| events.contains(event))
            .map(|&(_, flag)| flag)
            .collect();
        Plugin::fd_ready(self, fd, flags);
    }
}
