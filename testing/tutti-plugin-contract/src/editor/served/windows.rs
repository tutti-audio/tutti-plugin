//! The editor cases of what is Windows' alone, for an editor inside a window of the app's.

use tutti_shared_plugin::transcript::Kind;

use super::{EditorCase, LIMIT, Screen, editor, loop_until};
use crate::Format;
use crate::cases::{CaseContext, close, load, transcripts};
use crate::editor::is_clap;
use crate::hosting::Plugin;
use crate::os::{AppWindow, Awareness, post_key, same_awareness};

impl Screen {
    /// The system's DPI is not a case's to set.
    pub(super) fn set_dpi(&self, _: u32) {}
}

pub(super) fn cases(format: Format) -> Vec<(&'static str, EditorCase)> {
    let mut list: Vec<(&'static str, EditorCase)> =
        vec![("a_window_inside_has_the_apps_dpi_awareness", dpi_awareness)];
    if format == Format::Vst3 {
        list.push(("a_window_inside_hears_of_focus_and_keys", focus_and_keys));
    }
    list
}

/// A window of a DPI-unaware app and one of a per-monitor aware app each take an editor, whose window has their context:
/// the server, per-monitor aware itself, could put no window of its own context into the first.
fn dpi_awareness(context: &CaseContext<'_>, _: &Screen) {
    for awareness in [Awareness::Unaware, Awareness::PerMonitor] {
        let app = AppWindow::of(awareness);
        let mut plugin = load(context);
        open_in(&mut plugin, &app);
        let inside = inside(&app);
        assert!(
            same_awareness(inside, app.id()),
            "the window inside has another context"
        );
        close(plugin);
    }
}

fn open_in(plugin: &mut Plugin, app: &AppWindow) {
    let mut opened = editor(plugin).open_in(&app.handle(), 1.0);
    opened
        .recv_timeout(LIMIT)
        .unwrap_or_else(|e| panic!("open_in: {e}"));
}

/// The one window inside `app`.
fn inside(app: &AppWindow) -> u64 {
    let children = app.children();
    let [child] = children[..] else {
        panic!("one window inside the app's: {children:?}");
    };
    child
}

/// VST 3 is told when the app's thread moves the focus into the editor's window and out of it, and is given the keys the
/// window gets.
fn focus_and_keys(context: &CaseContext<'_>, screen: &Screen) {
    assert!(!is_clap(context.format));
    let app = AppWindow::new(screen);
    let mut plugin = load(context);
    open_in(&mut plugin, &app);
    let inside = inside(&app);
    let mut heard = |count: usize| {
        loop_until("the focus and the keys", || {
            let records = transcripts(&mut plugin);
            let heard: Vec<(Kind, u32, f64)> = records
                .last()
                .expect("a transcript")
                .records
                .iter()
                .filter(|r| matches!(r.kind, Kind::EditorFocus | Kind::EditorKey))
                .map(|r| (r.kind, r.id, r.value))
                .collect();
            (heard.len() >= count).then_some(heard)
        })
    };
    app.focus(inside);
    assert_eq!(heard(1), [(Kind::EditorFocus, 1, 0.0)]);
    for key in *b"HA" {
        post_key(inside, key);
    }
    heard(3);
    app.focus(app.id());
    assert_eq!(
        heard(4),
        [
            (Kind::EditorFocus, 1, 0.0),
            (Kind::EditorKey, u32::from(b'h'), 1.0),
            (Kind::EditorKey, u32::from(b'a'), 1.0),
            (Kind::EditorFocus, 0, 0.0),
        ]
    );
    close(plugin);
}
