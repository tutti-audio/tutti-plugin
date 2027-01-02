//! The cases of the editor: `Plugin::editor` and `Controller::editor`, checked against the calls
//! the test plugin's fake editor records. The order of the calls is the headers' (`clap/ext/gui.h`, `iplugview.h`,
//! `iplugviewcontentscalesupport.h`), and the windows are made-up handles, so no display is needed.

mod gestures;
pub(crate) mod served;

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::au::settle;
use crate::hosting::{Controller, Plugin, Processor};
use crate::menus::{action, ask, menus, ran, refused};
use raw_window_handle::{HandleError, HasWindowHandle, WindowHandle};
use tutti_plugin_host::Editor;
use tutti_plugin_types::{EditorSize, ErrorKind, Host, MenuPosition, Notice, PluginSource};
use tutti_shared_plugin::Window;
use tutti_shared_plugin::transcript::{Kind, Record, Saved};

use crate::cases::{
    Case, CaseContext, close, controller_transcripts, deactivate, transcripts, trigger_controller,
    trigger_plugin,
};
use crate::process::{end, layout, setup};
use crate::spec::trigger;
use crate::{Format, spec};

/// The window system of this platform as the test plugin's records name it: 1 Win32, 2 Cocoa, 3 X11.
const SYSTEM: u32 = if cfg!(windows) {
    1
} else if cfg!(target_os = "macos") {
    2
} else {
    3
};

/// Whether this platform's sizes are pixels, so that the host tells the plugin a scale.
const SCALED: bool = !cfg!(target_os = "macos");

/// The size the test plugin's editor starts with and the one it asks for.
const START: (u32, u32) = (400, 300);
const ASKED: (u32, u32) = (640, 480);

/// The largest side a format's size holds.
const LARGEST: u32 = 0x7fff_ffff;

/// The cases of the editor.
pub(crate) fn cases(format: Format) -> Vec<(&'static str, Case)> {
    // An Audio Unit's editor is a view it makes later, with none of the calls the other formats are checked for.
    if format == Format::Au {
        return au_cases();
    }
    let mut list: Vec<(&'static str, Case)> = vec![
        ("an_editor_is_called_in_the_headers_order", order_inactive),
        ("an_active_plugins_editor_is_called_in_order", order_active),
        ("opening_an_open_editor_is_invalid", open_twice),
        ("without_an_open_editor_nothing_is_called", not_open),
        ("a_refused_window_leaves_nothing", refused_window),
        ("a_scale_a_plugin_refuses_is_no_error", refused_scale),
        (
            "closing_the_plugin_ends_the_editor_first",
            closed_with_plugin,
        ),
        ("an_editor_stays_open_across_activation", across_activation),
        ("a_resize_the_plugin_asks_is_answered", resize_asked),
        ("a_resize_with_no_editor_open_is_refused", resize_unanswered),
        ("a_resize_from_another_thread_is_a_notice", resize_elsewhere),
        ("an_answer_that_panics_is_counted", panicking_answer),
        ("a_plugin_that_asks_for_its_editor_is_heard", requested),
        ("a_size_that_overflows_is_malformed", overflow),
        ("sizes_and_scales_out_of_range_are_invalid", out_of_range),
        ("no_editor_from_a_plugin_without_one", none),
        ("closing_the_editor_ends_the_plugins_menu", menu_closed),
    ];
    list.extend(format_cases(format));
    list.extend(gesture_cases(format));
    list
}

/// The app's calls of the in-process editor, for [`gestures`].
const CALLS: gestures::EditorCalls = gestures::EditorCalls {
    open: |context, controller| {
        open(context.format, &mut editor(controller.editor()));
    },
    shut: |controller| editor(controller.editor()).close(),
    open_inactive: |context, plugin| {
        open(context.format, &mut editor(plugin.editor()));
    },
    shut_inactive: |plugin| editor(plugin.editor()).close(),
};

fn gesture_cases(format: Format) -> Vec<(&'static str, Case)> {
    let [ends, unread, before] = gestures::NAMES;
    let mut list: Vec<(&'static str, Case)> = vec![
        (ends, |context| {
            gestures::ends_with_the_editor(context, &CALLS);
        }),
        (unread, |context| {
            gestures::ends_one_not_read_yet(context, &CALLS);
        }),
        (before, |context| {
            gestures::leaves_one_begun_before_it(context, &CALLS);
        }),
        ("a_dropped_controller_leaves_no_gesture", dropped_controller),
    ];
    if let Some(name) = gestures::inactive_name(format) {
        list.push((name, |context| {
            gestures::ends_one_of_an_inactive_plugin(context, &CALLS);
        }));
    }
    if let Some(name) = gestures::destroyed_name(format) {
        list.push((name, |context| {
            gestures::ends_with_a_destroyed_editor(context, &CALLS);
        }));
    }
    list
}

/// With the controller dropped there is nobody to tell, and the processor, which lives on, has no
/// gesture.
fn dropped_controller(context: &CaseContext<'_>) {
    let (mut controller, mut processor) = crate::events::start(context, 0);
    crate::edits::edit(context, &mut controller, &mut processor, trigger::EDIT_OPEN);
    let _ = controller.take_notices();
    let gain = tutti_plugin_types::ParamId::new(crate::spec::id::GAIN);
    assert!(processor.in_gesture(gain));
    drop(controller);
    assert!(!processor.in_gesture(gain));
    drop(processor);
}

fn format_cases(format: Format) -> Vec<(&'static str, Case)> {
    match format {
        Format::Clap => vec![
            (
                "a_menu_item_that_closes_the_editor_ends_the_menu",
                menu_closes,
            ),
            ("a_hide_is_answered_no", hide),
            ("a_destroyed_editor_is_ended", destroyed),
            (
                "a_deactivation_ends_a_destroyed_editor",
                destroyed_then_deactivated,
            ),
            (
                "a_closed_of_an_ended_editor_does_not_end_the_next",
                closed_before,
            ),
            ("a_lost_editor_stays_for_the_app_to_close", lost),
            (
                "a_kept_destroyed_editor_waits_for_the_close",
                destroyed_kept,
            ),
            (
                "an_editor_that_says_it_is_not_shown_stays_open",
                refused_show,
            ),
        ],
        Format::Vst3 => vec![("a_negative_rect_is_malformed", negative)],
        Format::Au => vec![],
    }
}

/// The cases of an Audio Unit's editor: those of the other formats that its interface can express, and its own, for a
/// view that is made later.
fn au_cases() -> Vec<(&'static str, Case)> {
    let mut list: Vec<(&'static str, Case)> = vec![
        ("opening_an_open_editor_is_invalid", open_twice),
        ("without_an_open_editor_nothing_is_called", not_open),
        (
            "closing_the_plugin_ends_the_editor_first",
            closed_with_plugin,
        ),
        ("an_editor_stays_open_across_activation", across_activation),
        ("an_editor_is_made_put_in_and_ended", view_in_order),
        ("an_editor_closed_on_its_way_is_gone", closed_on_its_way),
        ("a_plugin_that_asks_for_a_size_says_so", view_resize),
        ("a_fixed_editor_takes_the_size_it_asked_for", fixed),
        ("a_size_that_overflows_is_malformed", overflow),
        ("sizes_and_scales_out_of_range_are_invalid", out_of_range),
        ("no_editor_from_a_plugin_without_one", none),
    ];
    list.extend(gesture_cases(Format::Au));
    list
}

/// The view is made at the plugin's size, put in the app's view and, on a close, taken out and let go before the app's
/// view is.
fn view_in_order(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    let (window, number, dropped) = window(context.format);
    let returned = settle(&mut editor(plugin.editor()).open_in(window, 2.0, |_| true))
        .unwrap_or_else(|e| panic!("open: {e}"));
    assert_eq!(returned, size(START));
    let made = calls.of(&mut plugin);
    assert_eq!(
        made.first(),
        Some(&(Kind::EditorCreate, SYSTEM, 0.0)),
        "{made:?}"
    );
    assert!(
        made.contains(&(Kind::EditorParent, SYSTEM, number as f64)),
        "{made:?}"
    );
    assert!(
        made.contains(&(Kind::EditorSetSize, START.0, f64::from(START.1))),
        "{made:?}"
    );
    let mut shown = editor(plugin.editor());
    assert_eq!(shown.size().expect("a size"), size(START));
    assert!(shown.can_resize());
    shown.set_size(size((500, 400))).expect("set_size");
    assert_eq!(shown.size().expect("a size"), size((500, 400)));
    assert!(!dropped.get(), "the plugin holds the window");
    editor(plugin.editor()).close();
    assert!(dropped.get(), "the window is let go");
    assert!(!editor(plugin.editor()).is_open());
    assert!(!in_use(context, number), "the view is out of the window");
    close(plugin);
}

/// A view the unit has not handed over yet is the app's to close, by the editor's close or by the plugin's end: the open
/// answers `Gone` and the window is let go.
fn closed_on_its_way(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    let (window_, _, dropped) = window(context.format);
    let mut reply = editor(plugin.editor()).open_in(window_, 2.0, |_| true);
    editor(plugin.editor()).close();
    let error = settle(&mut reply).expect_err("closed on its way");
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    drop(reply);
    assert!(dropped.get(), "the window is let go");
    assert!(!editor(plugin.editor()).is_open());

    let (window_, _, dropped) = window(context.format);
    let mut reply = editor(plugin.editor()).open_in(window_, 2.0, |_| true);
    drop(plugin);
    let error = settle(&mut reply).expect_err("the plugin is gone");
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    drop(reply);
    assert!(dropped.get(), "the window is let go");
}

/// A unit's new preferred size is a notice: Apple's interface asks the app nothing.
fn view_resize(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    open(context.format, &mut editor(plugin.editor()));
    plugin.take_notices();
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_RESIZE);
    let notices = plugin.take_notices();
    assert!(
        notices.contains(&Notice::EditorResize(size(ASKED))),
        "{notices:?}"
    );
    close(plugin);
}

fn fixed(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_FIXED);
    open(context.format, &mut editor(plugin.editor()));
    assert!(!editor(plugin.editor()).can_resize());
    let error = editor(plugin.editor())
        .set_size(size((500, 400)))
        .expect_err("a fixed size");
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");

    trigger_plugin(&mut plugin, 0, trigger::EDITOR_RESIZE);
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    editor(plugin.editor())
        .set_size(size(ASKED))
        .expect("the size it asked for");
    assert_eq!(
        calls.of(&mut plugin),
        [(Kind::EditorSetSize, ASKED.0, f64::from(ASKED.1))]
    );
    close(plugin);
}

/// A menu the plugin asks for over its editor is at a position in that window, and goes with it.
fn menu_closed(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    open(context.format, &mut editor(plugin.editor()));
    let request = ask(&mut plugin, trigger::MENU);
    let (x, y) = spec::menu::AT;
    assert_eq!(request.position, MenuPosition::Window { x, y });
    editor(plugin.editor()).close();
    refused(
        &mut plugin,
        action(&request.items, "First"),
        ErrorKind::NotFound,
    );
    assert_eq!(ran(&mut plugin), []);
    // One not taken before the close is not told of after it.
    open(context.format, &mut editor(plugin.editor()));
    trigger_plugin(&mut plugin, 0, trigger::MENU);
    editor(plugin.editor()).close();
    assert_eq!(menus(plugin.take_notices()), []);
    close(plugin);
}

/// The plugin says its window closed from inside an item, which ends the menu it asked for.
fn menu_closes(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    open(context.format, &mut editor(plugin.editor()));
    let request = ask(&mut plugin, trigger::MENU);
    let listed = plugin.menu_items(None).expect("listed");
    plugin.run_menu_item(action(&listed, "Close")).expect("run");
    let notices = plugin.take_notices();
    assert!(notices.contains(&Notice::EditorClosed), "{notices:?}");
    assert!(!editor(plugin.editor()).is_open());
    refused(
        &mut plugin,
        action(&request.items, "First"),
        ErrorKind::NotFound,
    );
    plugin
        .run_menu_item(action(&listed, "First"))
        .expect("the listed items are still there");
    close(plugin);
}

fn is_clap(format: Format) -> bool {
    match format {
        Format::Clap => true,
        Format::Vst3 | Format::Au => false,
    }
}

fn size(sides: (u32, u32)) -> EditorSize {
    EditorSize::new(sides.0, sides.1)
}

/// What an app was asked to resize to, in order.
type Asked = Rc<RefCell<Vec<EditorSize>>>;

fn plugin(context: &CaseContext<'_>) -> Plugin {
    crate::cases::load(context)
}

fn activate(context: &CaseContext<'_>, plugin: Plugin) -> (Controller, Processor<f32>) {
    plugin
        .activate::<f32>(setup(layout(context, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"))
}

fn editor<'a>(found: Option<Editor<'a>>) -> Editor<'a> {
    found.expect("the test plugin has an editor")
}

/// What a case gives a host to put an editor in: a made-up window, and for an Audio Unit a real view in place of its
/// handle.
pub(crate) struct Parent {
    window: Window,
    view: Option<crate::au::View>,
}

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        match &self.view {
            None => self.window.window_handle(),
            Some(view) => view.window_handle(),
        }
    }
}

impl fmt::Debug for Parent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.window.fmt(f)
    }
}

/// A parent no case has used and the number the test plugin records it by; `on_drop` runs as it is dropped, while its
/// view is still there.
fn parent(format: Format, on_drop: impl FnOnce() + 'static) -> (Parent, u64) {
    static NEXT: AtomicU32 = AtomicU32::new(0x1000);
    let handle = NEXT.fetch_add(1, Ordering::Relaxed);
    let view = (format == Format::Au).then(crate::au::View::new);
    let number = view
        .as_ref()
        .map_or(u64::from(handle), crate::au::View::number);
    let window = Window::new(handle, on_drop);
    (Parent { window, view }, number)
}

/// A parent and whether it has been dropped.
fn window(format: Format) -> (Parent, u64, Rc<Cell<bool>>) {
    let dropped = Rc::new(Cell::new(false));
    let flag = Rc::clone(&dropped);
    let (parent, number) = parent(format, move || flag.set(true));
    (parent, number, dropped)
}

/// Opens the editor in a new window whose app answers every resize yes.
pub(crate) fn open(format: Format, editor: &mut Editor<'_>) -> (u64, Rc<Cell<bool>>) {
    open_answering(format, editor, |_| true)
}

fn open_answering(
    format: Format,
    editor: &mut Editor<'_>,
    answer: impl FnMut(EditorSize) -> bool + 'static,
) -> (u64, Rc<Cell<bool>>) {
    let (window, handle, dropped) = window(format);
    settle(&mut editor.open_in(window, 2.0, answer)).unwrap_or_else(|e| panic!("open: {e}"));
    (handle, dropped)
}

/// The editor's calls among the records of the object that has them: CLAP's plugin, VST 3's controller.
fn editor_records(all: Vec<Saved>) -> Vec<(Kind, u32, f64)> {
    let saved = all.into_iter().next_back().expect("a transcript");
    saved
        .records
        .iter()
        .filter(|r| {
            matches!(
                r.kind,
                Kind::EditorCreate
                    | Kind::EditorFrame
                    | Kind::EditorScale
                    | Kind::EditorParent
                    | Kind::EditorShow
                    | Kind::EditorSize
                    | Kind::EditorCanResize
                    | Kind::EditorAdjust
                    | Kind::EditorSetSize
                    | Kind::EditorRemoved
                    | Kind::EditorDestroy
                    | Kind::EditorAnswer
            )
        })
        .map(|&Record { kind, id, value }| (kind, id, value))
        .collect()
}

/// The editor's calls since the last read, `seen` counting those read.
struct Calls {
    seen: usize,
}

impl Calls {
    fn new() -> Calls {
        Calls { seen: 0 }
    }

    fn since(&mut self, all: Vec<Saved>) -> Vec<(Kind, u32, f64)> {
        let mut records = editor_records(all);
        let new = records.split_off(self.seen);
        self.seen += new.len();
        new
    }

    fn of(&mut self, plugin: &mut Plugin) -> Vec<(Kind, u32, f64)> {
        self.since(transcripts(plugin))
    }

    fn active(&mut self, controller: &mut Controller) -> Vec<(Kind, u32, f64)> {
        self.since(controller_transcripts(controller))
    }
}

/// What an ask whether the plugin has an editor makes of one: VST 3's view and frame; CLAP's nothing.
fn asked_for(format: Format) -> Vec<(Kind, u32, f64)> {
    match format {
        Format::Clap | Format::Au => vec![],
        Format::Vst3 => vec![(Kind::EditorCreate, 0, 0.0), (Kind::EditorFrame, 0, 1.0)],
    }
}

fn scaled(scale: f64) -> Vec<(Kind, u32, f64)> {
    if SCALED {
        vec![(Kind::EditorScale, 0, scale)]
    } else {
        vec![]
    }
}

/// An open at scale 2 in the window `handle`, in the headers' order: CLAP `create` embedded, `set_scale`,
/// `set_parent`, `show`; VST 3 `createView`, `setFrame` (made by the ask), the scale, `attached`.
fn opened(format: Format, handle: u64) -> Vec<(Kind, u32, f64)> {
    let parent = (Kind::EditorParent, SYSTEM, handle as f64);
    let mut calls = if is_clap(format) {
        vec![(Kind::EditorCreate, SYSTEM, 0.0)]
    } else {
        vec![]
    };
    calls.extend(scaled(2.0));
    calls.push(parent);
    if is_clap(format) {
        calls.push((Kind::EditorShow, 0, 0.0));
    }
    // The size `open_in` returns.
    calls.push((Kind::EditorSize, 0, 0.0));
    calls
}

/// The end of an open editor: CLAP `destroy`; VST 3 `setFrame(null)`, `removed` and the release.
fn ended(format: Format) -> Vec<(Kind, u32, f64)> {
    if is_clap(format) {
        vec![(Kind::EditorDestroy, 0, 0.0)]
    } else {
        vec![
            (Kind::EditorFrame, 0, 0.0),
            (Kind::EditorRemoved, 0, 0.0),
            (Kind::EditorDestroy, 0, 0.0),
        ]
    }
}

/// Reads the editor calls a `P` recorded since the last read.
type Records<P> = fn(&mut Calls, &mut P) -> Vec<(Kind, u32, f64)>;

/// Open, size, resize, scale and close, each making the calls of the headers, then the same again.
fn use_in_order<P>(
    context: &CaseContext<'_>,
    plugin: &mut P,
    of: fn(&mut P) -> Option<Editor<'_>>,
    records: Records<P>,
) {
    let mut calls = Calls::new();
    records(&mut calls, plugin);
    let mut made = asked_for(context.format);
    let (window, handle, dropped) = window(context.format);
    let returned = settle(&mut editor(of(plugin)).open_in(window, 2.0, |_| true))
        .unwrap_or_else(|e| panic!("open: {e}"));
    assert_eq!(returned, size(START));
    made.extend(opened(context.format, handle));
    assert_eq!(records(&mut calls, plugin), made);

    let mut shown = editor(of(plugin));
    assert_eq!(shown.size().expect("a size"), size(START));
    shown.set_size(size((500, 400))).expect("set_size");
    assert_eq!(shown.size().expect("a size"), size((500, 400)));
    assert!(shown.can_resize());
    assert_eq!(
        shown.adjust_size(size((437, 319))).expect("adjusted"),
        size((430, 310))
    );
    assert_eq!(shown.size().expect("a size"), size((500, 400)));
    shown.set_scale(1.5).expect("set_scale");
    let mut used = vec![
        (Kind::EditorSize, 0, 0.0),
        (Kind::EditorSetSize, 500, 400.0),
        (Kind::EditorSize, 0, 0.0),
        (Kind::EditorCanResize, 0, 0.0),
        (Kind::EditorAdjust, 437, 319.0),
        (Kind::EditorSize, 0, 0.0),
    ];
    used.extend(scaled(1.5));
    assert_eq!(records(&mut calls, plugin), used);
    assert!(!dropped.get(), "the plugin holds the window");

    let mut shown = editor(of(plugin));
    assert!(shown.is_open());
    records(&mut calls, plugin);
    let mut shown = editor(of(plugin));
    shown.close();
    assert!(dropped.get(), "the window is let go");
    shown.close();
    assert!(!shown.is_open());
    assert_eq!(records(&mut calls, plugin), ended(context.format));

    let mut again = asked_for(context.format);
    let (handle, _) = open(context.format, &mut editor(of(plugin)));
    again.extend(opened(context.format, handle));
    assert_eq!(records(&mut calls, plugin), again);
}

fn order_inactive(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    use_in_order(
        context,
        &mut plugin,
        |plugin| (**plugin).editor(),
        Calls::of,
    );
    close(plugin);
}

fn order_active(context: &CaseContext<'_>) {
    let plugin = plugin(context);
    let (mut controller, processor) = activate(context, plugin);
    use_in_order(
        context,
        &mut controller,
        |controller| (**controller).editor(),
        Calls::active,
    );
    end(controller, processor);
}

/// A second open is refused before the plugin is called, so no second editor or view is made; the window it was given
/// is let go.
fn open_twice(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    let mut calls = Calls::new();
    let mut shown = editor(plugin.editor());
    open(context.format, &mut shown);
    calls.of(&mut plugin);
    let (second, _, dropped) = window(context.format);
    let error = settle(&mut editor(plugin.editor()).open_in(second, 2.0, |_| true))
        .expect_err("open already");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert!(dropped.get());
    assert_eq!(calls.of(&mut plugin), []);
    assert!(editor(plugin.editor()).is_open());
    close(plugin);
}

fn not_open(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    let mut calls = Calls::new();
    let mut shown = editor(plugin.editor());
    assert!(!shown.is_open());
    assert!(!shown.can_resize());
    for (call, error) in [
        ("size", shown.size().map(drop)),
        ("set_size", shown.set_size(size(START))),
        ("adjust_size", shown.adjust_size(size(START)).map(drop)),
        ("set_scale", shown.set_scale(1.0)),
    ] {
        let error = error.expect_err(call);
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{call}: {error}");
    }
    shown.close();
    let mut made = asked_for(context.format);
    if context.format == Format::Vst3 {
        // VST 3's close ends the view that was made to ask, which was never attached.
        made.extend([(Kind::EditorFrame, 0, 0.0), (Kind::EditorDestroy, 0, 0.0)]);
    }
    assert_eq!(calls.of(&mut plugin), made);
    close(plugin);
}

/// A window the plugin does not take, or one with no handle: the editor that was made for it is ended, the window let
/// go, and a later open works.
fn refused_window(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_REFUSE_PARENT);
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    let (window_, handle, dropped) = window(context.format);
    let error =
        settle(&mut editor(plugin.editor()).open_in(window_, 2.0, |_| true)).expect_err("refused");
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert!(error.reason().starts_with("open: "), "{error}");
    assert!(dropped.get());
    let mut made = asked_for(context.format);
    made.extend(opened(context.format, handle));
    // Neither shown nor asked its size.
    made.retain(|call| !matches!(call.0, Kind::EditorShow | Kind::EditorSize));
    if is_clap(context.format) {
        made.push((Kind::EditorDestroy, 0, 0.0));
    } else {
        // Never attached, so not removed.
        made.extend([(Kind::EditorFrame, 0, 0.0), (Kind::EditorDestroy, 0, 0.0)]);
    }
    assert_eq!(calls.of(&mut plugin), made);
    assert!(!editor(plugin.editor()).is_open());

    trigger_plugin(&mut plugin, 0, 0);
    let flag = Rc::new(Cell::new(false));
    let dropped = Rc::clone(&flag);
    // A handle of zero is none.
    let error = settle(&mut editor(plugin.editor()).open_in(
        Window::new(0, move || dropped.set(true)),
        2.0,
        |_| true,
    ))
    .expect_err("no handle");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert!(flag.get());
    assert!(!editor(plugin.editor()).is_open());

    let mut shown = editor(plugin.editor());
    open(context.format, &mut shown);
    assert!(shown.is_open());
    close(plugin);
}

fn refused_scale(context: &CaseContext<'_>) {
    for refusal in [trigger::EDITOR_REFUSE_SCALE, trigger::EDITOR_SCALE_LATE] {
        let mut plugin = plugin(context);
        trigger_plugin(&mut plugin, 0, refusal);
        let mut shown = editor(plugin.editor());
        open(context.format, &mut shown);
        assert!(shown.is_open());
        shown.set_scale(1.5).expect("a refused scale is no error");
        close(plugin);
    }
}

/// Loads the test plugin again and answers whether any of its editors holds `handle`.
fn in_use(context: &CaseContext<'_>, handle: u64) -> bool {
    let mut probe = crate::cases::load(context);
    let in_use = transcripts(&mut probe)
        .last()
        .expect("a transcript")
        .parents
        .contains(&handle);
    close(probe);
    in_use
}

/// A window that, when dropped, records whether the plugin still had its handle.
fn watched(context: &CaseContext<'_>) -> (Parent, u64, Rc<Cell<Option<bool>>>) {
    let number = Rc::new(Cell::new(0));
    let recorded = Rc::clone(&number);
    let at_drop = Rc::new(Cell::new(None));
    let seen = Rc::clone(&at_drop);
    let path = context.plugin_files.file(context.format).to_owned();
    let id = spec::plugin_id(context.format);
    let main = context.main;
    let (parent, handle) = parent(context.format, move || {
        let handle = recorded.get();
        let source = PluginSource::new(&path).with_id(id.clone());
        let mut reply = tutti_plugin_host::Plugin::load(source, &Host::new("contract", "1"), main);
        let mut probe = settle(&mut reply)
            .map(Plugin::Local)
            .expect("the test plugin loads again");
        let saved = transcripts(&mut probe).pop().expect("a transcript");
        seen.set(Some(saved.parents.contains(&handle)));
        close(probe);
    });
    number.set(handle);
    (parent, handle, at_drop)
}

/// The object that recorded the editor's calls, by its serial number.
fn serial(all: Vec<Saved>) -> u32 {
    all.last().expect("a transcript").serial
}

/// Closing or dropping a plugin with an open editor, inactive or active, ends the editor first: the window is dropped
/// once the plugin no longer holds its handle, and the object ended its editor before it was terminated.
fn closed_with_plugin(context: &CaseContext<'_>) {
    type End = fn(&CaseContext<'_>, Plugin);
    let ends: [(&str, End); 4] = [
        ("Plugin::close", |_, plugin| close(plugin)),
        ("drop of a plugin", |_, plugin| drop(plugin)),
        ("Controller::close", |context, plugin| {
            let (controller, processor) = activate(context, plugin);
            end(controller, processor);
        }),
        ("drop of a controller", |context, plugin| {
            let (controller, processor) = activate(context, plugin);
            drop(processor);
            drop(controller);
        }),
    ];
    for (name, finish) in ends {
        // Loaded before the end, so that the library, and what it remembers of the ended object, stays.
        let mut probe = crate::cases::load(context);
        let (serial, at_drop) = crate::au::pool(|| {
            let mut plugin = plugin(context);
            let (window, handle, at_drop) = watched(context);
            settle(&mut editor(plugin.editor()).open_in(window, 2.0, |_| true)).expect("open");
            assert!(
                in_use(context, handle),
                "{name}: the editor holds its window"
            );
            let serial = serial(transcripts(&mut plugin));
            finish(context, plugin);
            (serial, at_drop)
        });
        assert_eq!(
            at_drop.get(),
            Some(false),
            "{name}: the window dropped once, after the plugin let it go"
        );
        let kinds = transcripts(&mut probe)
            .last()
            .and_then(|t| t.farewell(serial).map(<[Kind]>::to_vec))
            .expect("the ended object");
        let at = |kind| kinds.iter().position(|&k| k == kind);
        assert!(
            at(Kind::EditorDestroy) < at(Kind::Terminate) && at(Kind::EditorDestroy).is_some(),
            "{name}: {kinds:?}"
        );
        close(probe);
    }
}

fn across_activation(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    let mut calls = Calls::new();
    let (_, dropped) = open(context.format, &mut editor(plugin.editor()));
    calls.of(&mut plugin);
    let (mut controller, processor) = activate(context, plugin);
    assert_eq!(calls.active(&mut controller), []);
    let mut shown = editor(controller.editor());
    assert!(shown.is_open());
    assert_eq!(shown.size().expect("a size"), size(START));
    let mut plugin = deactivate(controller, processor);
    let mut shown = editor(plugin.editor());
    assert!(shown.is_open());
    assert!(!dropped.get());
    shown.close();
    assert!(dropped.get());
    close(plugin);
}

/// The answers the test plugin recorded: `(which request, yes)`.
fn answers(all: Vec<Saved>) -> Vec<(u32, bool)> {
    editor_records(all)
        .into_iter()
        .filter(|call| call.0 == Kind::EditorAnswer)
        .map(|(_, id, value)| (id, value == 1.0))
        .collect()
}

/// The app's closure is asked with the size the plugin wants, and its answer is the plugin's. VST 3 then gives the view
/// the size (`onSize`); CLAP's `request_resize` needs no `set_size`.
fn resize_asked(context: &CaseContext<'_>) {
    for yes in [true, false] {
        let mut plugin = plugin(context);
        let asked = Asked::default();
        let log = Rc::clone(&asked);
        open_answering(context.format, &mut editor(plugin.editor()), move |size| {
            log.borrow_mut().push(size);
            yes
        });
        let mut calls = Calls::new();
        calls.of(&mut plugin);
        trigger_plugin(&mut plugin, 0, trigger::EDITOR_RESIZE);
        assert_eq!(*asked.borrow(), [size(ASKED)], "answered {yes}");
        let made = calls.of(&mut plugin);
        assert_eq!(answers(transcripts(&mut plugin)), [(0, yes)]);
        let resized = made.contains(&(Kind::EditorSetSize, ASKED.0, f64::from(ASKED.1)));
        assert_eq!(resized, yes && !is_clap(context.format), "{made:?}");
        close(plugin);
    }
}

/// Without an open editor a resize is refused, and the answer of the one that was closed is dropped with it.
fn resize_unanswered(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    let answer = Rc::new(());
    let kept = Rc::clone(&answer);
    open_answering(context.format, &mut editor(plugin.editor()), move |_| {
        Rc::strong_count(&kept) > 0
    });
    assert_eq!(Rc::strong_count(&answer), 2);
    editor(plugin.editor()).close();
    assert_eq!(Rc::strong_count(&answer), 1);
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_RESIZE);
    // A VST 3 plugin asks through its view, which has ended.
    let refused: &[_] = if is_clap(context.format) {
        &[(0, false)]
    } else {
        &[]
    };
    assert_eq!(answers(transcripts(&mut plugin)), refused);
    close(plugin);
}

/// Off the main thread the app's closure is not called and the size is a notice. CLAP answers the plugin yes
/// (`gui.h`), VST 3 no. Raised by an inactive plugin, the notice is in the first take after the activation.
fn resize_elsewhere(context: &CaseContext<'_>) {
    let notice = [Notice::EditorResize(size(ASKED))];
    let mut plugin = plugin(context);
    let asked = Asked::default();
    let log = Rc::clone(&asked);
    open_answering(context.format, &mut editor(plugin.editor()), move |size| {
        log.borrow_mut().push(size);
        true
    });
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_RESIZE_THREAD);
    assert_eq!(
        answers(transcripts(&mut plugin)),
        [(0, is_clap(context.format))]
    );
    let (mut controller, processor) = activate(context, plugin);
    assert_eq!(controller.take_notices(), notice);
    assert_eq!(controller.take_notices(), []);
    trigger_controller(&mut controller, 0, trigger::EDITOR_RESIZE_THREAD, None);
    assert_eq!(controller.take_notices(), notice);
    assert_eq!(*asked.borrow(), []);
    end(controller, processor);
}

fn requested(context: &CaseContext<'_>) {
    let ways: &[u8] = match context.format {
        Format::Clap => &[trigger::OPEN_EDITOR, trigger::EDITOR_SHOW_THREAD],
        Format::Vst3 => &[trigger::OPEN_EDITOR],
        Format::Au => &[],
    };
    for &way in ways {
        let mut plugin = plugin(context);
        trigger_plugin(&mut plugin, 0, way);
        let (mut controller, processor) = activate(context, plugin);
        assert_eq!(
            controller.take_notices(),
            [Notice::EditorRequested],
            "trigger {way}"
        );
        assert_eq!(controller.take_notices(), []);
        trigger_controller(&mut controller, 0, way, None);
        assert_eq!(
            controller.take_notices(),
            [Notice::EditorRequested],
            "trigger {way}"
        );
        if is_clap(context.format) {
            assert_eq!(
                answers(controller_transcripts(&mut controller)),
                [(1, true), (1, true)]
            );
        }
        end(controller, processor);
    }
}

/// An editor whose size is no size is not opened.
fn overflow(context: &CaseContext<'_>) {
    impossible_size(context, trigger::EDITOR_OVERFLOW, "2^31 wide");
}

fn negative(context: &CaseContext<'_>) {
    impossible_size(context, trigger::EDITOR_NEGATIVE, "a negative side");
}

fn impossible_size(context: &CaseContext<'_>, told: u8, what: &str) {
    let mut plugin = plugin(context);
    trigger_plugin(&mut plugin, 0, told);
    let mut shown = editor(plugin.editor());
    let (window, _, dropped) = window(context.format);
    let error = settle(&mut shown.open_in(window, 2.0, |_| true)).expect_err(what);
    assert_eq!(error.kind(), ErrorKind::Malformed, "{error}");
    assert!(!shown.is_open(), "{what}: a failed open opens nothing");
    assert!(dropped.get(), "{what}: the window is let go of");
    close(plugin);
}

/// A scale that is not a positive normal number and a side past `i32::MAX` are the app's mistakes, and the plugin is
/// not called.
fn out_of_range(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    let bad = [0.0, -1.0, f64::NAN, f64::INFINITY];
    let mut calls = Calls::new();
    let mut shown = editor(plugin.editor());
    for scale in bad {
        let (window, _, dropped) = window(context.format);
        let error = settle(&mut shown.open_in(window, scale, |_| true)).expect_err("a bad scale");
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{scale}: {error}");
        assert!(dropped.get());
    }
    assert_eq!(calls.of(&mut plugin), asked_for(context.format));
    let mut shown = editor(plugin.editor());
    open(context.format, &mut shown);
    calls.of(&mut plugin);
    let mut shown = editor(plugin.editor());
    for scale in bad {
        let error = shown.set_scale(scale).expect_err("a bad scale");
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{scale}: {error}");
    }
    for sides in [(LARGEST + 1, 1), (1, LARGEST + 1)] {
        let error = shown.set_size(size(sides)).expect_err("too large");
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        let error = shown.adjust_size(size(sides)).expect_err("too large");
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    }
    assert_eq!(calls.of(&mut plugin), []);
    let mut shown = editor(plugin.editor());
    shown
        .set_size(size((LARGEST, 1)))
        .expect("the largest side");
    close(plugin);
}

/// No editor from a plugin that has none or none for this window system.
fn none(context: &CaseContext<'_>) {
    // Apple's interface names no window system.
    let other = (context.format != Format::Au).then_some(trigger::EDITOR_OTHER_SYSTEM);
    for missing in [trigger::NO_EDITOR].into_iter().chain(other) {
        let mut plugin = plugin(context);
        trigger_plugin(&mut plugin, 0, missing);
        assert!(plugin.editor().is_none(), "trigger {missing}");
        let mut calls = Calls::new();
        let made = calls.of(&mut plugin);
        let views = made.iter().filter(|c| c.0 == Kind::EditorCreate).count();
        let ends = made.iter().filter(|c| c.0 == Kind::EditorDestroy).count();
        assert_eq!(views, ends, "trigger {missing}: nothing is left: {made:?}");
        close(plugin);
    }
}

fn hide(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    open(context.format, &mut editor(plugin.editor()));
    let (mut controller, processor) = activate(context, plugin);
    trigger_controller(&mut controller, 0, trigger::EDITOR_HIDE, None);
    assert_eq!(
        answers(controller_transcripts(&mut controller)),
        [(2, false)]
    );
    assert_eq!(controller.take_notices(), []);
    assert!(editor(controller.editor()).is_open());
    end(controller, processor);
}

/// `gui.closed(true)`: the host answers with `destroy`, as `gui.h` asks, by the time the app reads the notice.
fn destroyed(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    let answer = Rc::new(());
    let kept = Rc::clone(&answer);
    let (_, dropped) = open_answering(context.format, &mut editor(plugin.editor()), move |_| {
        Rc::strong_count(&kept) > 0
    });
    let (mut controller, processor) = activate(context, plugin);
    let mut calls = Calls::new();
    calls.active(&mut controller);
    trigger_controller(&mut controller, 0, trigger::EDITOR_CLOSED, None);
    assert_eq!(controller.take_notices(), [Notice::EditorClosed]);
    assert_eq!(Rc::strong_count(&answer), 1, "the app's answer is dropped");
    assert_eq!(calls.active(&mut controller), ended(context.format));
    assert!(dropped.get());
    assert!(!editor(controller.editor()).is_open());
    end(controller, processor);
}

/// The plugin said `closed(true)` and is deactivated before any take: the app's answer ends with the editor.
fn destroyed_then_deactivated(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    let answer = Rc::new(());
    let kept = Rc::clone(&answer);
    let (_, dropped) = open_answering(context.format, &mut editor(plugin.editor()), move |_| {
        Rc::strong_count(&kept) > 0
    });
    let (mut controller, processor) = activate(context, plugin);
    trigger_controller(&mut controller, 0, trigger::EDITOR_CLOSED, None);
    let mut plugin = deactivate(controller, processor);
    assert!(dropped.get());
    assert!(!editor(plugin.editor()).is_open());
    assert_eq!(Rc::strong_count(&answer), 1, "the app's answer is dropped");
    close(plugin);
}

/// Inside `Editor::defer_destroy` the take that gives the notice ends nothing: the app's `close` does.
fn destroyed_kept(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    let answer = Rc::new(());
    let kept = Rc::clone(&answer);
    let (_, dropped) = open_answering(context.format, &mut editor(plugin.editor()), move |_| {
        Rc::strong_count(&kept) > 0
    });
    let (mut controller, processor) = activate(context, plugin);
    let mut calls = Calls::new();
    calls.active(&mut controller);
    trigger_controller(&mut controller, 0, trigger::EDITOR_CLOSED, None);
    let notices = Editor::defer_destroy(|| controller.take_notices());
    assert_eq!(notices, [Notice::EditorClosed]);
    assert_eq!(calls.active(&mut controller), []);
    assert!(editor(controller.editor()).is_open());
    assert!(!dropped.get());
    assert_eq!(
        Rc::strong_count(&answer),
        2,
        "an open editor's answer stays"
    );
    editor(controller.editor()).close();
    assert_eq!(calls.active(&mut controller), ended(context.format));
    assert!(dropped.get());
    end(controller, processor);
}

/// The plugin said `closed(true)`, and the app closed the editor and opened it again before it read any notice.
fn closed_before(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    open(context.format, &mut editor(plugin.editor()));
    let (mut controller, processor) = activate(context, plugin);
    trigger_controller(&mut controller, 0, trigger::EDITOR_CLOSED, None);
    let mut shown = editor(controller.editor());
    shown.close();
    let (_, dropped) = open(context.format, &mut shown);
    assert_eq!(controller.take_notices(), []);
    assert!(editor(controller.editor()).is_open());
    assert!(!dropped.get());
    end(controller, processor);
}

fn lost(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    let (_, dropped) = open(context.format, &mut editor(plugin.editor()));
    let (mut controller, processor) = activate(context, plugin);
    trigger_controller(&mut controller, 0, trigger::EDITOR_LOST, None);
    assert_eq!(controller.take_notices(), [Notice::EditorClosed]);
    assert!(editor(controller.editor()).is_open());
    assert!(!dropped.get());
    end(controller, processor);
}

fn refused_show(context: &CaseContext<'_>) {
    let mut plugin = plugin(context);
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_REFUSE_SHOW);
    let mut calls = Calls::new();
    let (window, handle, dropped) = window(context.format);
    editor(plugin.editor())
        .open_in(window, 2.0, |_| true)
        .try_wait()
        .expect("open");
    assert_eq!(calls.of(&mut plugin), opened(context.format, handle));
    assert!(editor(plugin.editor()).is_open());
    assert!(!dropped.get());
    close(plugin);
}

/// A panic in the app's answer is caught, counted and answered no.
fn panicking_answer(context: &CaseContext<'_>) {
    let (mut controller, processor) = activate(context, plugin(context));
    open_answering(context.format, &mut editor(controller.editor()), |_| {
        panic!("an answer that panics")
    });
    assert_eq!(controller.counts().panics, 0);
    trigger_controller(&mut controller, 0, trigger::EDITOR_RESIZE, None);
    assert_eq!(controller.counts().panics, 1);
    assert_eq!(
        answers(controller_transcripts(&mut controller)),
        [(0, false)]
    );
    end(controller, processor);
}
