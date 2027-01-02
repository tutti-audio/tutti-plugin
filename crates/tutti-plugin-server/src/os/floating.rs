//! Where a window of the server's goes on macOS, by which process is in front: [`place`].

/// A process, as far as [`place`] asks about it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Process {
    pub(crate) id: u32,
    /// `None` when the system does not say.
    pub(crate) parent: Option<u32>,
}

/// Where a window goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// At the normal level, shown, as any window.
    Ordinary,
    /// Shown above the windows at the normal level.
    Floating,
    /// Off the screen until the app is in front again.
    Hidden,
}

/// Where the windows of the server `server`, which the process `app` started, go while `front` is
/// in front. `app_comes_to_front` says whether a user can bring the app in front: when not, no
/// window is hidden, as none could come back.
///
/// In front for the app are the app, the server, and every other process that either started:
/// another server of the app's is one.
pub(crate) fn place(
    app: u32,
    server: u32,
    app_comes_to_front: bool,
    front: Option<Process>,
) -> Place {
    let Some(front) = front.filter(|_| app_comes_to_front) else {
        return Place::Ordinary;
    };
    let is_ours = |id| id == app || id == server;
    if is_ours(front.id) || front.parent.is_some_and(is_ours) {
        Place::Floating
    } else {
        Place::Hidden
    }
}

#[cfg(test)]
mod tests {
    use super::{Place, Process, place};

    const APP: u32 = 100;
    const SERVER: u32 = 200;

    fn front(id: u32, parent: u32) -> Option<Process> {
        Some(Process {
            id,
            parent: Some(parent),
        })
    }

    fn of_a_gui_app(front: Option<Process>) -> Place {
        place(APP, SERVER, true, front)
    }

    #[test]
    fn the_window_floats_while_the_app_or_a_process_of_its_is_in_front() {
        for (what, front) in [
            ("the app", front(APP, 1)),
            ("this server", front(SERVER, APP)),
            ("another server of the app's", front(201, APP)),
            ("a program the server started", front(300, SERVER)),
        ] {
            assert_eq!(of_a_gui_app(front), Place::Floating, "{what}");
        }
    }

    #[test]
    fn the_window_is_hidden_while_another_app_is_in_front() {
        assert_eq!(of_a_gui_app(front(900, 1)), Place::Hidden);
        let unknown = Some(Process {
            id: 900,
            parent: None,
        });
        assert_eq!(of_a_gui_app(unknown), Place::Hidden);
    }

    #[test]
    fn a_window_is_never_hidden_for_an_app_that_cannot_come_to_the_front() {
        // A program run from a terminal: the terminal is in front, and the program never is.
        for front in [front(900, 1), front(APP, 1), None] {
            assert_eq!(
                place(APP, SERVER, false, front),
                Place::Ordinary,
                "{front:?}"
            );
        }
    }

    #[test]
    fn nothing_is_hidden_while_nothing_is_known_to_be_in_front() {
        assert_eq!(of_a_gui_app(None), Place::Ordinary);
    }
}
