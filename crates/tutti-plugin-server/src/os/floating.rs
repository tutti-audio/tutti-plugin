//! Where a window of the server's goes on macOS, by which process is in front: [`place`]. And for
//! a panel of the server's inside the app, which window has the keyboard after it: [`had_keyboard`]
//! and [`next_key`].

/// A process, as far as [`place`] asks about it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Process {
    pub(crate) id: u32,
    /// `None` when the system does not say.
    pub(crate) parent: Option<u32>,
}

/// Whether the system has ever called the app a regular one.
///
/// A regular app has a Dock icon, so a user can always bring it in front. Asked again, the system
/// may for a moment give no app, or not call it regular. It may do so as another process ends and
/// the app is activated.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SeenRegular(bool);

impl SeenRegular {
    pub(crate) const NOT_YET: SeenRegular = SeenRegular(false);

    /// After the system's answer whether the app is ordinary now, `None` when it has no app to
    /// give.
    pub(crate) fn record(self, answer: Option<bool>) -> SeenRegular {
        SeenRegular(self.0 || answer == Some(true))
    }
}

/// The process that takes a child whose parent died.
const LAUNCHD: u32 = 1;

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
/// in front. `is_regular` is the system's answer whether the app is an ordinary one now, and `seen`
/// what it has said up to and with that. Only an ordinary app has its windows hidden, as another's
/// could not come back.
///
/// In front for the app are the app, the server, and every other process that either started.
/// Another server of the app's is one.
///
/// While the app itself is in front, having been regular is enough. It plainly can come there, and
/// no momentary answer moves its windows. So one that has turned into an accessory since floats
/// while in front. As its level drops after, its editor may come in front of the other app's window.
///
/// `app` is 1, `launchd`, for a server that lost the process that started it before it could ask.
/// That is no app, and its windows are ordinary.
pub(crate) fn place(
    app: u32,
    server: u32,
    is_regular: Option<bool>,
    seen: SeenRegular,
    front: Option<Process>,
) -> Place {
    let Some(front) = front.filter(|_| app != LAUNCHD) else {
        return Place::Ordinary;
    };
    let is_ours = |id| id == app || id == server;
    // With the app in front, what it has been; else what it is, as far as the system says.
    let is_regular_app = match front.id == app {
        true => seen.0,
        false => is_regular.unwrap_or(seen.0),
    };
    if !is_regular_app {
        Place::Ordinary
    } else if is_ours(front.id) || front.parent.is_some_and(is_ours) {
        Place::Floating
    } else {
        Place::Hidden
    }
}

/// Which window of the app's a panel of the server inside it takes to have had the keyboard,
/// `before` being the one so far, as `resigned` gives it up: `is_the_panel` for the panel's own.
#[cfg_attr(
    not(feature = "in-app"),
    allow(dead_code, reason = "the server inside the app's alone")
)]
pub(crate) fn had_keyboard<W>(before: Option<W>, resigned: W, is_the_panel: bool) -> Option<W> {
    if is_the_panel { before } else { Some(resigned) }
}

/// Which window gets the keyboard as a panel closes: the one that had it before, if the panel has
/// it now and that one can take it.
#[cfg_attr(
    not(feature = "in-app"),
    allow(dead_code, reason = "the server inside the app's alone")
)]
pub(crate) fn next_key<W>(
    panel_has_it: bool,
    had: Option<W>,
    can_take: impl FnOnce(&W) -> bool,
) -> Option<W> {
    had.filter(|window| panel_has_it && can_take(window))
}

#[cfg(test)]
mod tests {
    use super::{Lowering, Place, Process, SeenRegular, had_keyboard, lower, next_key, place};

    /// The keyboard goes to `a`, to `b`, to the panel, and back to `b`.
    #[test]
    fn a_closing_panel_gives_the_keyboard_to_the_window_that_had_it_last() {
        let had = had_keyboard(None, 'a', false);
        let had = had_keyboard(had, 'b', false);
        assert_eq!(next_key(true, had, |_| true), Some('b'));
        // The panel giving it up changes nothing.
        let had = had_keyboard(had, 'p', true);
        assert_eq!(had, Some('b'));
        // A panel without the keyboard moves none, nor is it given to a window that is gone.
        assert_eq!(next_key(false, had, |_| true), None);
        assert_eq!(next_key(true, had, |_| false), None);
        assert_eq!(next_key(true, None::<char>, |_| true), None);
    }

    const APP: u32 = 100;
    const SERVER: u32 = 200;

    fn front(id: u32, parent: u32) -> Option<Process> {
        Some(Process {
            id,
            parent: Some(parent),
        })
    }

    /// Every kind of process in front that is the app's: the app first.
    fn ours() -> [Option<Process>; 4] {
        [
            // The app itself, then this server, another one, and a program the server started.
            front(APP, 1),
            front(SERVER, APP),
            front(201, APP),
            front(300, SERVER),
        ]
    }

    fn others() -> [Option<Process>; 2] {
        [
            front(900, 1),
            Some(Process {
                id: 900,
                parent: None,
            }),
        ]
    }

    /// The place after the system has answered `answers` about the app, the last one now.
    fn after(answers: &[Option<bool>], front: Option<Process>) -> Place {
        let seen = answers
            .iter()
            .fold(SeenRegular::NOT_YET, |seen, &answer| seen.record(answer));
        let now = answers.last().copied().flatten();
        place(APP, SERVER, now, seen, front)
    }

    const REGULAR: Option<bool> = Some(true);
    const NOT_REGULAR: Option<bool> = Some(false);
    const NO_APP: Option<bool> = None;

    #[test]
    fn an_ordinary_apps_window_floats_while_a_process_of_its_is_in_front() {
        for answers in [&[REGULAR][..], &[NOT_REGULAR, REGULAR]] {
            for front in ours() {
                assert_eq!(after(answers, front), Place::Floating, "{front:?}");
            }
        }
    }

    #[test]
    fn an_ordinary_apps_window_is_hidden_while_another_app_is_in_front() {
        for answers in [&[REGULAR][..], &[NOT_REGULAR, REGULAR]] {
            for front in others() {
                assert_eq!(after(answers, front), Place::Hidden, "{front:?}");
            }
        }
    }

    /// An accessory app, a program run from a terminal, and an app the system has never given.
    #[test]
    fn an_app_never_said_to_be_ordinary_has_ordinary_windows() {
        for answers in [&[NOT_REGULAR][..], &[NO_APP], &[NOT_REGULAR, NO_APP]] {
            for front in ours().into_iter().chain(others()) {
                assert_eq!(
                    after(answers, front),
                    Place::Ordinary,
                    "{answers:?} {front:?}"
                );
            }
        }
    }

    #[test]
    fn a_momentary_other_answer_changes_nothing_while_the_app_is_in_front() {
        for answer in [NOT_REGULAR, NO_APP] {
            assert_eq!(
                after(&[REGULAR, answer], front(APP, 1)),
                Place::Floating,
                "{answer:?}"
            );
        }
    }

    #[test]
    fn with_no_app_given_what_was_said_of_it_holds_for_the_others_in_front() {
        let [_, server, sibling, child] = ours();
        for front in [server, sibling, child] {
            assert_eq!(after(&[REGULAR, NO_APP], front), Place::Floating);
        }
        for front in others() {
            assert_eq!(after(&[REGULAR, NO_APP], front), Place::Hidden);
        }
    }

    #[test]
    fn an_app_that_is_ordinary_no_more_is_not_hidden() {
        let [_, server, sibling, child] = ours();
        for front in [server, sibling, child].into_iter().chain(others()) {
            assert_eq!(
                after(&[REGULAR, NOT_REGULAR], front),
                Place::Ordinary,
                "{front:?}"
            );
        }
    }

    #[test]
    fn a_server_that_had_no_app_left_to_ask_about_has_ordinary_windows() {
        // Whatever `launchd` started names it as its parent, as the server does.
        for front in [front(900, 1), front(SERVER, 1), front(1, 0)] {
            for answer in [REGULAR, NO_APP] {
                let seen = SeenRegular::NOT_YET.record(REGULAR);
                assert_eq!(
                    place(1, SERVER, answer, seen, front),
                    Place::Ordinary,
                    "{answer:?} {front:?}"
                );
            }
        }
    }

    #[test]
    fn nothing_is_hidden_while_nothing_is_known_to_be_in_front() {
        for answers in [
            &[REGULAR][..],
            &[NOT_REGULAR],
            &[NO_APP],
            &[REGULAR, NOT_REGULAR],
            &[REGULAR, NO_APP],
        ] {
            assert_eq!(after(answers, None), Place::Ordinary, "{answers:?}");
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
}
