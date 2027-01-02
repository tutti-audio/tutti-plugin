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

/// What is done to a plugin's own window that was raised, once the server's no longer float.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lowering {
    /// It goes back to the normal level.
    pub(crate) sets_level: bool,
    /// It is put behind the other windows of its level.
    pub(crate) orders_back: bool,
}

/// What is done to a raised window, `is_floating` saying whether it is still at the level it was
/// given and `is_on_screen` whether it is there to be seen. Ordering a window shows it, so one that
/// is not on the screen, which the plugin or its user has closed or hidden, is not ordered.
pub(crate) fn lower(place: Place, is_floating: bool, is_on_screen: bool) -> Lowering {
    Lowering {
        sets_level: is_floating,
        orders_back: place == Place::Hidden && is_on_screen,
    }
}

/// Where the windows of the server `server`, which the process `app` started, go while `front` is
/// in front. `app_comes_to_front` says whether a user can bring the app in front: when not, no
/// window is hidden, as none could come back.
///
/// `None` while the system does not say what either is, as it may not while an app ends or comes in
/// front: the windows stay where they are, and the caller looks again.
///
/// In front for the app are the app, the server, and every other process that either started:
/// another server of the app's is one.
pub(crate) fn place(
    app: u32,
    server: u32,
    app_comes_to_front: Option<bool>,
    front: Option<Process>,
) -> Option<Place> {
    if !app_comes_to_front? {
        return Some(Place::Ordinary);
    }
    let front = front?;
    let is_ours = |id| id == app || id == server;
    Some(if is_ours(front.id) || front.parent.is_some_and(is_ours) {
        Place::Floating
    } else {
        Place::Hidden
    })
}

#[cfg(test)]
mod tests {
    use super::{Lowering, Place, Process, lower, place};

    const APP: u32 = 100;
    const SERVER: u32 = 200;

    fn front(id: u32, parent: u32) -> Option<Process> {
        Some(Process {
            id,
            parent: Some(parent),
        })
    }

    fn of_a_gui_app(front: Option<Process>) -> Option<Place> {
        place(APP, SERVER, Some(true), front)
    }

    #[test]
    fn the_window_floats_while_the_app_or_a_process_of_its_is_in_front() {
        for (what, front) in [
            ("the app", front(APP, 1)),
            ("this server", front(SERVER, APP)),
            ("another server of the app's", front(201, APP)),
            ("a program the server started", front(300, SERVER)),
        ] {
            assert_eq!(of_a_gui_app(front), Some(Place::Floating), "{what}");
        }
    }

    #[test]
    fn the_window_is_hidden_while_another_app_is_in_front() {
        assert_eq!(of_a_gui_app(front(900, 1)), Some(Place::Hidden));
        let unknown = Some(Process {
            id: 900,
            parent: None,
        });
        assert_eq!(of_a_gui_app(unknown), Some(Place::Hidden));
    }

    #[test]
    fn a_window_is_never_hidden_for_an_app_that_cannot_come_to_the_front() {
        // A program run from a terminal: the terminal is in front, and the program never is.
        for front in [front(900, 1), front(APP, 1), None] {
            assert_eq!(
                place(APP, SERVER, Some(false), front),
                Some(Place::Ordinary),
                "{front:?}"
            );
        }
    }

    #[test]
    fn a_raised_window_that_is_off_the_screen_is_never_ordered() {
        for place in [Place::Hidden, Place::Ordinary, Place::Floating] {
            assert!(!lower(place, true, false).orders_back, "{place:?}");
        }
    }

    #[test]
    fn a_raised_window_on_the_screen_goes_behind_only_when_ours_are_hidden() {
        assert_eq!(
            lower(Place::Hidden, true, true),
            Lowering {
                sets_level: true,
                orders_back: true
            }
        );
        // Every editor closed, the app still in front.
        assert!(!lower(Place::Floating, true, true).orders_back);
    }

    #[test]
    fn a_level_the_plugin_has_set_since_is_left() {
        assert!(!lower(Place::Hidden, false, true).sets_level);
    }

    #[test]
    fn no_place_is_given_while_the_system_does_not_say_what_is_in_front() {
        assert_eq!(of_a_gui_app(None), None);
    }

    #[test]
    fn no_place_is_given_while_the_system_does_not_say_what_the_app_is() {
        for front in [front(900, 1), front(APP, 1), None] {
            assert_eq!(place(APP, SERVER, None, front), None, "{front:?}");
        }
    }
}
