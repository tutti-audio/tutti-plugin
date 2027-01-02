//! The editor inside a window of the app's (`open_in`), on X11 and Windows: the window is the test's, on a thread of its
//! own on Windows, and the server puts one of its own into it.

use tutti_plugin_client as client;
use tutti_plugin_client::raw_window_handle::{
    RawWindowHandle, Win32WindowHandle, XlibWindowHandle,
};
use tutti_plugin_types::{EditorSize, ErrorKind, Notice};
use tutti_shared_plugin::transcript::Kind;

#[cfg(all(unix, not(target_os = "macos")))]
use super::x11::AppWindow;
use super::{
    EditorCase, LIMIT, Screen, activate, active_editor, answers, editor, ends_with_plugin,
    loop_until, opened_at, plugin_with_wake, unparented,
};
use crate::Format;
use crate::cases::{CaseContext, close, deactivate, load, transcripts, trigger_plugin};
use crate::editor::{ASKED, Calls, SCALED, START, asked_for, ended, is_clap};
use crate::hosting::Plugin;
#[cfg(windows)]
use crate::os::AppWindow;
use crate::os::Raw;
use crate::spec::trigger;

pub(super) fn cases(format: Format) -> Vec<(&'static str, EditorCase)> {
    vec![
        (
            "an_editor_inside_a_window_opens_and_closes",
            open_close as EditorCase,
        ),
        ("an_editor_inside_a_window_is_laid_out_by_the_app", laid_out),
        (
            "a_resize_in_one_call_returns_the_size_it_became",
            resized_at_once,
        ),
        (
            "a_resize_asked_inside_a_window_is_refused_and_told",
            resize_refused,
        ),
        (
            "an_apps_window_destroyed_closes_the_editor_inside",
            destroyed,
        ),
        ("a_window_that_is_no_window_is_refused", bad_parent),
        ("editors_of_two_plugins_share_an_apps_window", two_inside),
        (
            "an_editor_inside_a_window_stays_across_activation",
            across_activation,
        ),
        (
            "closing_the_plugin_ends_the_editor_inside_first",
            closed_with_plugin,
        ),
        ("a_server_that_dies_leaves_the_apps_window", server_dies),
    ]
    .into_iter()
    .chain((format == Format::Vst3).then_some((
        "a_view_inside_a_window_is_not_told_the_displays_scale",
        own_scale as EditorCase,
    )))
    .collect()
}

fn size(sides: (u32, u32)) -> EditorSize {
    EditorSize::new(sides.0, sides.1)
}

/// The open inside `app` at `scale`, with the size it answers.
fn open_in(mut editor: client::Editor<'_>, app: &AppWindow, scale: f64) -> EditorSize {
    let size = editor
        .open_in(&app.handle(), scale)
        .wait_timeout(LIMIT)
        .unwrap_or_else(|e| panic!("open_in: {e}"));
    assert!(editor.is_open());
    size
}

/// The one window inside `app`.
fn inside(app: &AppWindow) -> u64 {
    let children = app.children();
    let [child] = children[..] else {
        panic!("one window inside the app's: {children:?}");
    };
    child
}

fn wait<T: Send + 'static>(mut reply: client::Reply<T>) -> Result<T, tutti_plugin_types::Error> {
    reply.wait_timeout(LIMIT).map_err(Into::into)
}

/// The window the server made is inside the app's and the plugin is given it, with the calls of an open in a window of
/// the server's, at the app's scale.
fn open_close(context: &CaseContext<'_>, screen: &Screen) {
    let app = AppWindow::new(screen);
    let mut plugin = load(context);
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    assert_eq!(open_in(editor(&mut plugin), &app, 2.0), size(START));
    let child = inside(&app);
    app.sized(child, START);
    let mut made = asked_for(context.format);
    made.extend(opened_at(
        context.format,
        if SCALED { Some(2.0) } else { None },
    ));
    assert_eq!(unparented(calls.of(&mut plugin)), made);

    let error = wait(editor(&mut plugin).open_in(&app.handle(), 1.0)).expect_err("open already");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");

    wait(editor(&mut plugin).close()).unwrap_or_else(|e| panic!("close: {e}"));
    assert!(!editor(&mut plugin).is_open());
    assert_eq!(calls.of(&mut plugin), ended(context.format));
    app.gone(child);
    assert!(app.exists());

    let error = wait(editor(&mut plugin).open_in(&app.handle(), 0.0)).expect_err("no scale");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert_eq!(app.children(), []);
    open_in(editor(&mut plugin), &app, 1.0);
    close(plugin);
}

/// `size`, `can_resize`, `adjust_size`, `set_size` and `set_scale` are the plugin's, and the window inside takes the
/// size the app gives.
fn laid_out(context: &CaseContext<'_>, screen: &Screen) {
    let app = AppWindow::new(screen);
    let mut plugin = load(context);
    let error = wait(editor(&mut plugin).size()).expect_err("not open");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert!(!wait(editor(&mut plugin).can_resize()).expect("answered"));
    let error = wait(editor(&mut plugin).set_size(size(ASKED))).expect_err("not open");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");

    open_in(editor(&mut plugin), &app, 1.0);
    let child = inside(&app);
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    assert_eq!(
        wait(editor(&mut plugin).size()).expect("a size"),
        size(START)
    );
    assert!(wait(editor(&mut plugin).can_resize()).expect("answered"));
    let adjusted = wait(editor(&mut plugin).adjust_size(size((437, 319)))).expect("adjusted");
    assert_eq!(adjusted, size((430, 310)));
    app.sized(child, START);
    wait(editor(&mut plugin).set_size(adjusted)).expect("taken");
    app.sized(child, (430, 310));
    let made = calls.of(&mut plugin);
    assert!(made.contains(&(Kind::EditorAdjust, 437, 319.0)), "{made:?}");
    assert!(
        made.contains(&(Kind::EditorSetSize, 430, 310.0)),
        "{made:?}"
    );
    wait(editor(&mut plugin).set_scale(1.5)).expect("a scale");
    let told: Vec<_> = calls
        .of(&mut plugin)
        .into_iter()
        .filter(|call| call.0 == Kind::EditorScale)
        .collect();
    assert_eq!(told.len(), usize::from(SCALED), "{told:?}");
    assert!(told.iter().all(|call| call.2 == 1.5), "{told:?}");
    close(plugin);
}

/// [`resize`](client::Editor::resize) gives the plugin the size it takes of the one asked for, and
/// answers with it.
fn resized_at_once(context: &CaseContext<'_>, screen: &Screen) {
    let app = AppWindow::new(screen);
    let mut plugin = load(context);
    let error = wait(editor(&mut plugin).resize(size(ASKED))).expect_err("not open");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");

    open_in(editor(&mut plugin), &app, 1.0);
    let child = inside(&app);
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    let became = wait(editor(&mut plugin).resize(size((437, 319)))).expect("resized");
    assert_eq!(became, size((430, 310)));
    app.sized(child, (430, 310));
    let made = calls.of(&mut plugin);
    assert!(made.contains(&(Kind::EditorAdjust, 437, 319.0)), "{made:?}");
    assert!(
        made.contains(&(Kind::EditorSetSize, 430, 310.0)),
        "{made:?}"
    );
    close(plugin);
}

/// The plugin asks for a size, on the main thread and from a thread of its own: it is answered no where it waits for an
/// answer, nothing changes, and the app is told, which gives the size with `set_size`.
fn resize_refused(context: &CaseContext<'_>, screen: &Screen) {
    let app = AppWindow::new(screen);
    for way in [trigger::EDITOR_RESIZE, trigger::EDITOR_RESIZE_THREAD] {
        let mut plugin = load(context);
        open_in(editor(&mut plugin), &app, 1.0);
        let child = inside(&app);
        let mut calls = Calls::new();
        calls.of(&mut plugin);
        trigger_plugin(&mut plugin, 0, way);
        if way == trigger::EDITOR_RESIZE {
            assert_eq!(answers(transcripts(&mut plugin)), [(0, false)]);
        }
        assert_eq!(
            plugin.take_notices(),
            [Notice::EditorResize(size(ASKED))],
            "trigger {way}"
        );
        app.sized(child, START);
        let made = calls.of(&mut plugin);
        assert!(
            !made.iter().any(|call| call.0 == Kind::EditorSetSize),
            "{made:?}"
        );
        wait(editor(&mut plugin).set_size(size(ASKED))).expect("taken");
        app.sized(child, ASKED);
        let resized = (Kind::EditorSetSize, ASKED.0, f64::from(ASKED.1));
        assert!(calls.of(&mut plugin).contains(&resized));
        close(plugin);
        app.gone(child);
    }
}

/// The app's window is destroyed with the editor in it: the editor is ended and told as closed, and the plugin goes on,
/// to open in another window.
fn destroyed(context: &CaseContext<'_>, screen: &Screen) {
    let app = AppWindow::new(screen);
    let mut loaded = plugin_with_wake(context);
    open_in(editor(&mut loaded.plugin), &app, 1.0);
    let child = inside(&app);
    let mut calls = Calls::new();
    calls.of(&mut loaded.plugin);
    app.destroy();
    loaded.hear(&Notice::EditorClosed);
    assert!(!editor(&mut loaded.plugin).is_open());
    assert_eq!(calls.of(&mut loaded.plugin), ended(context.format));
    app.gone(child);
    let next = AppWindow::new(screen);
    open_in(editor(&mut loaded.plugin), &next, 1.0);
    inside(&next);
    close(loaded.plugin);
}

/// The id of a window that has gone, and a handle of the other window system: the open fails and nothing is made.
fn bad_parent(context: &CaseContext<'_>, screen: &Screen) {
    let gone = AppWindow::new(screen);
    let handle = gone.handle();
    gone.destroy();
    let other = if cfg!(windows) {
        RawWindowHandle::Xlib(XlibWindowHandle::new(1))
    } else {
        let one = std::num::NonZeroIsize::MIN;
        RawWindowHandle::Win32(Win32WindowHandle::new(one))
    };
    let mut plugin = load(context);
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    for parent in [handle, Raw(other)] {
        let error = wait(editor(&mut plugin).open_in(&parent, 1.0)).expect_err("no window");
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        assert!(error.reason().starts_with("open: "), "{error}");
        assert!(!editor(&mut plugin).is_open());
    }
    let made = calls.of(&mut plugin);
    assert!(
        made.iter().all(|call| call.0 != Kind::EditorParent),
        "{made:?}"
    );
    let app = AppWindow::new(screen);
    open_in(editor(&mut plugin), &app, 1.0);
    close(plugin);
}

/// Two plugins' editors in one window of the app's, each in a window of its own: one closes alone, and the app's window
/// destroyed closes both.
fn two_inside(context: &CaseContext<'_>, screen: &Screen) {
    let app = AppWindow::new(screen);
    let (mut first, mut second, mut third) = (
        plugin_with_wake(context),
        plugin_with_wake(context),
        plugin_with_wake(context),
    );
    open_in(editor(&mut first.plugin), &app, 1.0);
    let of_first = inside(&app);
    open_in(editor(&mut second.plugin), &app, 1.0);
    open_in(editor(&mut third.plugin), &app, 1.0);
    assert_eq!(app.children().len(), 3);
    wait(editor(&mut first.plugin).close()).expect("closed");
    app.gone(of_first);
    assert_eq!(app.children().len(), 2);
    assert!(editor(&mut second.plugin).is_open());
    app.destroy();
    for loaded in [&mut second, &mut third] {
        loaded.hear(&Notice::EditorClosed);
        assert!(!editor(&mut loaded.plugin).is_open());
    }
    close(first.plugin);
    close(second.plugin);
    close(third.plugin);
}

fn across_activation(context: &CaseContext<'_>, screen: &Screen) {
    let app = AppWindow::new(screen);
    let mut plugin = load(context);
    open_in(editor(&mut plugin), &app, 1.0);
    let child = inside(&app);
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    let (mut controller, processor) = activate(context, plugin);
    assert_eq!(calls.active(&mut controller), []);
    assert!(active_editor(&mut controller).is_open());
    wait(active_editor(&mut controller).set_size(size((430, 310)))).expect("taken");
    app.sized(child, (430, 310));
    let asked = wait(active_editor(&mut controller).size()).expect("a size");
    assert_eq!(asked, size((430, 310)));
    let mut plugin = deactivate(controller, processor);
    assert!(editor(&mut plugin).is_open());
    assert_eq!(inside(&app), child);
    close(plugin);
    app.gone(child);
}

fn closed_with_plugin(context: &CaseContext<'_>, screen: &Screen) {
    let app = AppWindow::new(screen);
    let open = |plugin: &mut Plugin| {
        open_in(editor(plugin), &app, 1.0);
    };
    ends_with_plugin(context, &open, &|window| app.gone(window));
    assert!(app.exists());
}

/// The server is killed with its window inside the app's: the editor is not open, and the app's window stays, to take
/// the editor of another server.
fn server_dies(context: &CaseContext<'_>, screen: &Screen) {
    let crate::Hosting::Server(server) = context.hosting else {
        panic!("a case of the server's");
    };
    let app = AppWindow::new(screen);
    let mut plugin = load(context);
    open_in(editor(&mut plugin), &app, 1.0);
    let child = inside(&app);
    server.kill();
    loop_until("the editor is not open", || {
        (!editor(&mut plugin).is_open()).then_some(())
    });
    app.gone(child);
    assert!(app.exists());

    let server = client::Server::spawn(screen.server(), client::Timeouts::new().with_spawn(LIMIT))
        .wait()
        .unwrap_or_else(|e| panic!("the server does not start: {e}"));
    let context = &CaseContext {
        plugin_files: context.plugin_files,
        format: context.format,
        main: context.main,
        hosting: crate::Hosting::Server(&server),
    };
    let mut plugin = load(context);
    open_in(editor(&mut plugin), &app, 1.0);
    inside(&app);
    close(plugin);
}

/// The scale of an editor inside a window of the app's is the app's to say: the display's, told to an editor in a window
/// of the server's, is not.
fn own_scale(context: &CaseContext<'_>, screen: &Screen) {
    assert!(!is_clap(context.format));
    let app = AppWindow::new(screen);
    screen.set_dpi(192);
    let mut plugin = load(context);
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    open_in(editor(&mut plugin), &app, 1.25);
    screen.set_dpi(144);
    // Another window's open, which the server answers after it has read what the display said before.
    let mut probe = load(context);
    open_in(editor(&mut probe), &app, 1.0);
    let told: Vec<f64> = calls
        .of(&mut plugin)
        .into_iter()
        .filter(|call| call.0 == Kind::EditorScale)
        .map(|call| call.2)
        .collect();
    assert_eq!(told, if SCALED { vec![1.25] } else { vec![] });
    close(probe);
    close(plugin);
}
