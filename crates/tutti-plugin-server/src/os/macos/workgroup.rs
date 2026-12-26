//! The app's audio workgroup, which the audio threads join so that macOS schedules them with the
//! app's own audio thread.
//!
//! The main thread sets it and each audio thread follows. Every workgroup the app sets is linked to
//! the one before it and kept until the server ends: an app sets one when its audio device changes,
//! and an audio thread then never frees one, nor is in one that is gone.

use std::io;
use std::ptr;
use std::sync::OnceLock;

use tutti_ipc_workgroup::{Joined, Workgroup};

/// What the app set at one time: a workgroup, or none.
struct Link {
    workgroup: Option<Workgroup>,
    /// What it set after that.
    next: OnceLock<&'static Link>,
}

impl Link {
    fn new(workgroup: Option<Workgroup>) -> &'static Link {
        Box::leak(Box::new(Link {
            workgroup,
            next: OnceLock::new(),
        }))
    }
}

/// The workgroup set last, for the main thread to replace and for audio threads to start from.
#[derive(Clone, Copy)]
pub(crate) struct CurrentWorkgroup(&'static Link);

impl CurrentWorkgroup {
    /// None yet.
    pub(crate) fn new() -> CurrentWorkgroup {
        CurrentWorkgroup(Link::new(None))
    }

    /// Opens the workgroup the app gave `name`, for every audio thread to join; with no name they
    /// leave. On an error they stay in the one they have.
    pub(crate) fn set(&mut self, name: Option<&str>) -> io::Result<()> {
        let link = Link::new(name.map(Workgroup::open).transpose()?);
        // The main thread alone sets, always on the last link, so there is no other next one.
        let _ = self.0.next.set(link);
        self.0 = link;
        Ok(())
    }
}

/// The calling audio thread's place in the app's workgroup. It leaves when this is dropped.
pub(crate) struct Membership {
    link: &'static Link,
    joined: Option<Joined<'static>>,
}

impl Membership {
    /// Joins `current`. A thread the system refuses goes on without.
    pub(crate) fn new(current: CurrentWorkgroup) -> Membership {
        let mut membership = Membership {
            link: current.0,
            joined: None,
        };
        membership.join();
        membership
    }

    /// Moves to the workgroup the app has set since, if it has. It allocates, frees and waits for
    /// nothing.
    pub(crate) fn update(&mut self) {
        let mut last = self.link;
        while let Some(next) = last.next.get() {
            last = next;
        }
        if !ptr::eq(last, self.link) {
            self.link = last;
            self.join();
        }
    }

    fn join(&mut self) {
        // A thread is in one workgroup at a time.
        self.joined = None;
        let workgroup = self.link.workgroup.as_ref();
        self.joined = workgroup.and_then(|workgroup| workgroup.join().ok());
    }
}
