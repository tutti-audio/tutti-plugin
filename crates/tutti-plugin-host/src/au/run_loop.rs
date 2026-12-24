//! An Audio Unit runs on the main thread's own run loop and asks nothing of the app's.

use std::os::fd::RawFd;

use tutti_au::State;
use web_time::Instant;

use crate::FdEvents;
use crate::au::AuPlugin;
use crate::run_loop::{Descriptors, RunLoopBinding};

impl<S: State> RunLoopBinding for AuPlugin<S> {
    fn deadline(&mut self) -> Option<Instant> {
        None
    }

    fn poll(&mut self, _: Instant) {}
}

impl<S: State> Descriptors for AuPlugin<S> {
    fn fds(&mut self) -> Vec<(RawFd, FdEvents)> {
        Vec::new()
    }

    fn fd_ready(&mut self, _: RawFd, _: FdEvents) {}
}
