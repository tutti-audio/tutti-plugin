//! VST 3's run loop, `Linux::IRunLoop`, which the binding keeps and schedules.

#[cfg(target_os = "linux")]
mod linux {
    use std::os::fd::RawFd;

    use tutti_vst3::{Main, Plugin};
    use web_time::Instant;

    use crate::FdEvents;
    use crate::run_loop::{Descriptors, RunLoopBinding};

    impl<S: Main> RunLoopBinding for Plugin<S> {
        fn deadline(&mut self) -> Option<Instant> {
            self.run_loop().deadline()
        }

        fn poll(&mut self, now: Instant) {
            self.run_loop().poll(now);
        }
    }

    impl<S: Main> Descriptors for Plugin<S> {
        /// The binding lists one descriptor per handler; `IEventHandler` has `onFDIsSet` alone,
        /// which the SDK's sample host calls for a descriptor that can be read.
        fn fds(&mut self) -> Vec<(RawFd, FdEvents)> {
            let run_loop = self.run_loop();
            let mut fds: Vec<(RawFd, FdEvents)> = Vec::new();
            for fd in run_loop.fds().iter() {
                if fds.iter().all(|&(listed, _)| listed != fd) {
                    fds.push((fd, FdEvents::READ));
                }
            }
            fds
        }

        fn fd_ready(&mut self, fd: RawFd, events: FdEvents) {
            // A read finds an error too.
            if events.intersects(FdEvents::READ | FdEvents::ERROR) {
                self.run_loop().fd_ready(fd);
            }
        }
    }
}

/// The SDK has a run loop on Linux alone, so a plugin has nothing to register elsewhere.
#[cfg(not(target_os = "linux"))]
mod elsewhere {
    use tutti_vst3::{Main, Plugin};
    use web_time::Instant;

    use crate::run_loop::RunLoopBinding;

    impl<S: Main> RunLoopBinding for Plugin<S> {
        fn deadline(&mut self) -> Option<Instant> {
            None
        }

        fn poll(&mut self, _: Instant) {}
    }

    #[cfg(unix)]
    impl<S: Main> crate::run_loop::Descriptors for Plugin<S> {
        fn fds(&mut self) -> Vec<(std::os::fd::RawFd, crate::FdEvents)> {
            Vec::new()
        }

        fn fd_ready(&mut self, _: std::os::fd::RawFd, _: crate::FdEvents) {}
    }
}
