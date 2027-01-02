//! The app's audio workgroup, which the audio threads join so that macOS schedules them with the
//! app's own audio thread.
//!
//! The main thread sets it and each audio thread follows. A workgroup is opened once for each name
//! and kept for as long as the process runs, in a list that only grows: an audio thread then never
//! frees one, nor is in one that is gone. A name is never given to a second workgroup. An app that
//! keeps the `Workgroup` of each device and sets it again adds nothing; one that asks the device
//! anew gets a new name each time, and the list grows by one.

use std::io;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use tutti_ipc_workgroup::{Joined, Workgroup};
use tutti_plugin_types::hosting::LastChosen;

/// A workgroup that was set, by its name; the first is none.
struct Link {
    name: Option<Box<str>>,
    workgroup: Option<Workgroup>,
    /// The one opened after it.
    next: OnceLock<&'static Link>,
}

/// The process's list, which a server in the app shares among its connections.
static NONE: Link = Link {
    name: None,
    workgroup: None,
    next: OnceLock::new(),
};

/// The place of the link to `name`, which is opened and added if there is none.
fn place_of(name: &str) -> io::Result<u32> {
    /// Held while the list is read for adding to it, which no audio thread does.
    static ADDING: Mutex<()> = Mutex::new(());
    let _adding = ADDING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut last = &NONE;
    let mut place = 0;
    while let Some(next) = last.next.get() {
        last = next;
        place += 1;
        if last.name.as_deref() == Some(name) {
            return Ok(place);
        }
    }
    let link = Link {
        name: Some(name.into()),
        workgroup: Some(Workgroup::open(name)?),
        next: OnceLock::new(),
    };
    // Nothing else adds while the lock is held.
    let _ = last.next.set(Box::leak(Box::new(link)));
    Ok(place + 1)
}

/// The link at `place`. It allocates and waits for nothing.
fn link_at(place: u32) -> Option<&'static Link> {
    (0..place).try_fold(&NONE, |link, _| link.next.get().copied())
}

/// The workgroup one connection's app set last, for the main thread to replace and for its audio
/// threads to follow.
#[derive(Clone)]
pub(crate) struct CurrentWorkgroup(Arc<LastChosen>);

impl CurrentWorkgroup {
    /// None yet.
    pub(crate) fn new() -> CurrentWorkgroup {
        CurrentWorkgroup(Arc::new(LastChosen::new()))
    }

    /// Opens the workgroup the app gave `name`, for every audio thread to join; with no name they
    /// leave. On an error they stay in the one they have.
    pub(crate) fn set(&mut self, name: Option<&str>) -> io::Result<()> {
        self.0.choose(name.map(place_of).transpose()?.unwrap_or(0));
        Ok(())
    }
}

/// The calling audio thread's place in the app's workgroup. It leaves when this is dropped.
pub(crate) struct Membership {
    current: CurrentWorkgroup,
    /// The number of the choice last followed.
    number: u32,
    joined: Option<Joined<'static>>,
}

impl Membership {
    /// Joins `current`. A thread the system refuses goes on without.
    pub(crate) fn new(current: CurrentWorkgroup) -> Membership {
        let mut membership = Membership {
            current,
            number: 0,
            joined: None,
        };
        membership.update();
        membership
    }

    /// Moves to the workgroup the app has set since, if it has. It allocates, frees and waits for
    /// nothing.
    pub(crate) fn update(&mut self) {
        // The same workgroup set again is joined again, as by a thread the system refused.
        let choice = self.current.0.chosen();
        if choice.number == self.number {
            return;
        }
        let Some(link) = link_at(choice.place) else {
            return;
        };
        self.number = choice.number;
        // A thread is in one workgroup at a time.
        self.joined = None;
        let workgroup = link.workgroup.as_ref();
        self.joined = workgroup.and_then(|workgroup| workgroup.join().ok());
    }
}
