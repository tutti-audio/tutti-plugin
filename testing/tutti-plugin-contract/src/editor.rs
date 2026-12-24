//! The cases of the editor: `Plugin::editor` and `Controller::editor`, checked against the calls
//! the test plugin's fake editor records. The order of the calls is the headers' (`clap/ext/gui.h`, `iplugview.h`,
//! `iplugviewcontentscalesupport.h`), and the windows are made-up handles, so no display is needed.

pub(crate) mod served;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::hosting::answer_now;
use crate::hosting::{Controller, Plugin, Processor};
use crate::menus::{action, ask, menus, ran, refused};
use tutti_plugin_host::Editor;
use tutti_plugin_types::{EditorSize, ErrorKind, Host, MenuPosition, Notice, PluginSource};
use tutti_shared_plugin::Window;
use tutti_shared_plugin::transcript::{Kind, Record, Saved};

use crate::cases::{
    Case, Ctx, close, controller_transcripts, deactivate, transcripts, trigger_controller,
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
    list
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
    }
}

/// A menu the plugin asks for over its editor is at a position in that window, and goes with it.
fn menu_closed(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    open(&mut editor(plugin.editor()));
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
    open(&mut editor(plugin.editor()));
    trigger_plugin(&mut plugin, 0, trigger::MENU);
    editor(plugin.editor()).close();
    assert_eq!(menus(plugin.take_notices()), []);
    close(plugin);
}

/// The plugin says its window closed from inside an item, which ends the menu it asked for.
fn menu_closes(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    open(&mut editor(plugin.editor()));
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
        Format::Vst3 => false,
    }
}

fn size(sides: (u32, u32)) -> EditorSize {
    EditorSize::new(sides.0, sides.1)
}

/// What an app was asked to resize to, in order.
type Asked = Rc<RefCell<Vec<EditorSize>>>;

fn plugin(ctx: &Ctx<'_>) -> Plugin {
    crate::cases::load(ctx)
}

fn activate(ctx: &Ctx<'_>, plugin: Plugin) -> (Controller, Processor<f32>) {
    plugin
        .activate::<f32>(setup(layout(ctx, false)))
        .unwrap_or_else(|e| panic!("the test plugin does not activate: {e:?}"))
}

fn editor<'a>(found: Option<Editor<'a>>) -> Editor<'a> {
    found.expect("the test plugin has an editor")
}

/// A window no case has used, and whether it has been dropped.
fn window() -> (Window, u32, Rc<Cell<bool>>) {
    static NEXT: AtomicU32 = AtomicU32::new(0x1000);
    let handle = NEXT.fetch_add(1, Ordering::Relaxed);
    let dropped = Rc::new(Cell::new(false));
    let flag = Rc::clone(&dropped);
    (Window::new(handle, move || flag.set(true)), handle, dropped)
}

/// Opens the editor in a new window whose app answers every resize yes.
fn open(editor: &mut Editor<'_>) -> (u32, Rc<Cell<bool>>) {
    open_answering(editor, |_| true)
}

fn open_answering(
    editor: &mut Editor<'_>,
    answer: impl FnMut(EditorSize) -> bool + 'static,
) -> (u32, Rc<Cell<bool>>) {
    let (window, handle, dropped) = window();
    editor
        .open_in(window, 2.0, answer)
        .try_recv()
        .unwrap_or_else(|e| panic!("open: {e}"));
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
    if is_clap(format) {
        vec![]
    } else {
        vec![(Kind::EditorCreate, 0, 0.0), (Kind::EditorFrame, 0, 1.0)]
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
fn opened(format: Format, handle: u32) -> Vec<(Kind, u32, f64)> {
    let parent = (Kind::EditorParent, SYSTEM, f64::from(handle));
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
    ctx: &Ctx<'_>,
    plugin: &mut P,
    of: fn(&mut P) -> Option<Editor<'_>>,
    records: Records<P>,
) {
    let mut calls = Calls::new();
    records(&mut calls, plugin);
    let mut made = asked_for(ctx.format);
    let (window, handle, dropped) = window();
    let returned = editor(of(plugin))
        .open_in(window, 2.0, |_| true)
        .try_recv()
        .unwrap_or_else(|e| panic!("open: {e}"));
    assert_eq!(returned, size(START));
    made.extend(opened(ctx.format, handle));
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
    assert_eq!(records(&mut calls, plugin), ended(ctx.format));

    let mut again = asked_for(ctx.format);
    let (handle, _) = open(&mut editor(of(plugin)));
    again.extend(opened(ctx.format, handle));
    assert_eq!(records(&mut calls, plugin), again);
}

fn order_inactive(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    use_in_order(ctx, &mut plugin, |plugin| (**plugin).editor(), Calls::of);
    close(plugin);
}

fn order_active(ctx: &Ctx<'_>) {
    let plugin = plugin(ctx);
    let (mut controller, processor) = activate(ctx, plugin);
    use_in_order(
        ctx,
        &mut controller,
        |controller| (**controller).editor(),
        Calls::active,
    );
    end(controller, processor);
}

/// A second open is refused before the plugin is called, so no second editor or view is made; the window it was given
/// is let go.
fn open_twice(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    let mut calls = Calls::new();
    let mut shown = editor(plugin.editor());
    open(&mut shown);
    calls.of(&mut plugin);
    let (second, _, dropped) = window();
    let error = answer_now(&editor(plugin.editor()).open_in(second, 2.0, |_| true))
        .expect_err("open already");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert!(dropped.get());
    assert_eq!(calls.of(&mut plugin), []);
    assert!(editor(plugin.editor()).is_open());
    close(plugin);
}

fn not_open(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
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
    let mut made = asked_for(ctx.format);
    if !is_clap(ctx.format) {
        // VST 3's close ends the view that was made to ask, which was never attached.
        made.extend([(Kind::EditorFrame, 0, 0.0), (Kind::EditorDestroy, 0, 0.0)]);
    }
    assert_eq!(calls.of(&mut plugin), made);
    close(plugin);
}

/// A window the plugin does not take, or one with no handle: the editor that was made for it is ended, the window let
/// go, and a later open works.
fn refused_window(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_REFUSE_PARENT);
    let mut calls = Calls::new();
    calls.of(&mut plugin);
    let (window_, handle, dropped) = window();
    let error =
        answer_now(&editor(plugin.editor()).open_in(window_, 2.0, |_| true)).expect_err("refused");
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert!(error.reason().starts_with("open: "), "{error}");
    assert!(dropped.get());
    let mut made = asked_for(ctx.format);
    made.extend(opened(ctx.format, handle));
    // Neither shown nor asked its size.
    made.retain(|call| !matches!(call.0, Kind::EditorShow | Kind::EditorSize));
    if is_clap(ctx.format) {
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
    let error = answer_now(&editor(plugin.editor()).open_in(
        Window::new(0, move || dropped.set(true)),
        2.0,
        |_| true,
    ))
    .expect_err("no handle");
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    assert!(flag.get());
    assert!(!editor(plugin.editor()).is_open());

    let mut shown = editor(plugin.editor());
    open(&mut shown);
    assert!(shown.is_open());
    close(plugin);
}

fn refused_scale(ctx: &Ctx<'_>) {
    for refusal in [trigger::EDITOR_REFUSE_SCALE, trigger::EDITOR_SCALE_LATE] {
        let mut plugin = plugin(ctx);
        trigger_plugin(&mut plugin, 0, refusal);
        let mut shown = editor(plugin.editor());
        open(&mut shown);
        assert!(shown.is_open());
        shown.set_scale(1.5).expect("a refused scale is no error");
        close(plugin);
    }
}

/// Loads the test plugin again and answers whether any of its editors holds `handle`.
fn in_use(ctx: &Ctx<'_>, handle: u32) -> bool {
    let mut probe = crate::cases::load(ctx);
    let in_use = transcripts(&mut probe)
        .last()
        .expect("a transcript")
        .parents
        .contains(&u64::from(handle));
    close(probe);
    in_use
}

/// A window that, when dropped, records whether the plugin still had its handle.
fn watched(ctx: &Ctx<'_>) -> (Window, u32, Rc<Cell<Option<bool>>>) {
    let (_, handle, _) = window();
    let at_drop = Rc::new(Cell::new(None));
    let seen = Rc::clone(&at_drop);
    let path = ctx.rig.file(ctx.format).to_owned();
    let id = spec::plugin_id(ctx.format);
    let main = ctx.main;
    let window = Window::new(handle, move || {
        let source = PluginSource::new(&path).with_id(id.clone());
        let mut probe = tutti_plugin_host::Plugin::load(source, &Host::new("contract", "1"), main)
            .try_recv()
            .map(Plugin::Local)
            .expect("the test plugin loads again");
        let saved = transcripts(&mut probe).pop().expect("a transcript");
        seen.set(Some(saved.parents.contains(&u64::from(handle))));
        close(probe);
    });
    (window, handle, at_drop)
}

/// The object that recorded the editor's calls, by its serial number.
fn serial(all: Vec<Saved>) -> u32 {
    all.last().expect("a transcript").serial
}

/// Closing or dropping a plugin with an open editor, inactive or active, ends the editor first: the window is dropped
/// once the plugin no longer holds its handle, and the object ended its editor before it was terminated.
fn closed_with_plugin(ctx: &Ctx<'_>) {
    type End = fn(&Ctx<'_>, Plugin);
    let ends: [(&str, End); 4] = [
        ("Plugin::close", |_, plugin| close(plugin)),
        ("drop of a plugin", |_, plugin| drop(plugin)),
        ("Controller::close", |ctx, plugin| {
            let (controller, processor) = activate(ctx, plugin);
            end(controller, processor);
        }),
        ("drop of a controller", |ctx, plugin| {
            let (controller, processor) = activate(ctx, plugin);
            drop(processor);
            drop(controller);
        }),
    ];
    for (name, finish) in ends {
        let mut plugin = plugin(ctx);
        let (window, handle, at_drop) = watched(ctx);
        editor(plugin.editor())
            .open_in(window, 2.0, |_| true)
            .try_recv()
            .expect("open");
        assert!(in_use(ctx, handle), "{name}: the editor holds its window");
        let serial = serial(transcripts(&mut plugin));
        // Loaded before the end, so that the library, and what it remembers of the ended object, stays.
        let mut probe = crate::cases::load(ctx);
        finish(ctx, plugin);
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

fn across_activation(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    let mut calls = Calls::new();
    let (_, dropped) = open(&mut editor(plugin.editor()));
    calls.of(&mut plugin);
    let (mut controller, processor) = activate(ctx, plugin);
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
fn resize_asked(ctx: &Ctx<'_>) {
    for yes in [true, false] {
        let mut plugin = plugin(ctx);
        let asked = Asked::default();
        let log = Rc::clone(&asked);
        open_answering(&mut editor(plugin.editor()), move |size| {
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
        assert_eq!(resized, yes && !is_clap(ctx.format), "{made:?}");
        close(plugin);
    }
}

/// Without an open editor a resize is refused, and the answer of the one that was closed is dropped with it.
fn resize_unanswered(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    let answer = Rc::new(());
    let kept = Rc::clone(&answer);
    open_answering(&mut editor(plugin.editor()), move |_| {
        Rc::strong_count(&kept) > 0
    });
    assert_eq!(Rc::strong_count(&answer), 2);
    editor(plugin.editor()).close();
    assert_eq!(Rc::strong_count(&answer), 1);
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_RESIZE);
    // A VST 3 plugin asks through its view, which has ended.
    let refused: &[_] = if is_clap(ctx.format) {
        &[(0, false)]
    } else {
        &[]
    };
    assert_eq!(answers(transcripts(&mut plugin)), refused);
    close(plugin);
}

/// Off the main thread the app's closure is not called and the size is a notice. CLAP answers the plugin yes
/// (`gui.h`), VST 3 no. Raised by an inactive plugin, the notice is in the first take after the activation.
fn resize_elsewhere(ctx: &Ctx<'_>) {
    let notice = [Notice::EditorResize(size(ASKED))];
    let mut plugin = plugin(ctx);
    let asked = Asked::default();
    let log = Rc::clone(&asked);
    open_answering(&mut editor(plugin.editor()), move |size| {
        log.borrow_mut().push(size);
        true
    });
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_RESIZE_THREAD);
    assert_eq!(
        answers(transcripts(&mut plugin)),
        [(0, is_clap(ctx.format))]
    );
    let (mut controller, processor) = activate(ctx, plugin);
    assert_eq!(controller.take_notices(), notice);
    assert_eq!(controller.take_notices(), []);
    trigger_controller(&mut controller, 0, trigger::EDITOR_RESIZE_THREAD, None);
    assert_eq!(controller.take_notices(), notice);
    assert_eq!(*asked.borrow(), []);
    end(controller, processor);
}

fn requested(ctx: &Ctx<'_>) {
    let ways: &[u8] = match ctx.format {
        Format::Clap => &[trigger::OPEN_EDITOR, trigger::EDITOR_SHOW_THREAD],
        Format::Vst3 => &[trigger::OPEN_EDITOR],
    };
    for &way in ways {
        let mut plugin = plugin(ctx);
        trigger_plugin(&mut plugin, 0, way);
        let (mut controller, processor) = activate(ctx, plugin);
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
        if is_clap(ctx.format) {
            assert_eq!(
                answers(controller_transcripts(&mut controller)),
                [(1, true), (1, true)]
            );
        }
        end(controller, processor);
    }
}

/// An editor whose size is no size is not opened.
fn overflow(ctx: &Ctx<'_>) {
    impossible_size(ctx, trigger::EDITOR_OVERFLOW, "2^31 wide");
}

fn negative(ctx: &Ctx<'_>) {
    impossible_size(ctx, trigger::EDITOR_NEGATIVE, "a negative side");
}

fn impossible_size(ctx: &Ctx<'_>, told: u8, what: &str) {
    let mut plugin = plugin(ctx);
    trigger_plugin(&mut plugin, 0, told);
    let mut shown = editor(plugin.editor());
    let (window, _, dropped) = window();
    let error = answer_now(&shown.open_in(window, 2.0, |_| true)).expect_err(what);
    assert_eq!(error.kind(), ErrorKind::Malformed, "{error}");
    assert!(!shown.is_open(), "{what}: a failed open opens nothing");
    assert!(dropped.get(), "{what}: the window is let go of");
    close(plugin);
}

/// A scale that is not a positive normal number and a side past `i32::MAX` are the app's mistakes, and the plugin is
/// not called.
fn out_of_range(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    let bad = [0.0, -1.0, f64::NAN, f64::INFINITY];
    let mut calls = Calls::new();
    let mut shown = editor(plugin.editor());
    for scale in bad {
        let (window, _, dropped) = window();
        let error = answer_now(&shown.open_in(window, scale, |_| true)).expect_err("a bad scale");
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{scale}: {error}");
        assert!(dropped.get());
    }
    assert_eq!(calls.of(&mut plugin), asked_for(ctx.format));
    let mut shown = editor(plugin.editor());
    open(&mut shown);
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
fn none(ctx: &Ctx<'_>) {
    for missing in [trigger::NO_EDITOR, trigger::EDITOR_OTHER_SYSTEM] {
        let mut plugin = plugin(ctx);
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

fn hide(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    open(&mut editor(plugin.editor()));
    let (mut controller, processor) = activate(ctx, plugin);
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
fn destroyed(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    let answer = Rc::new(());
    let kept = Rc::clone(&answer);
    let (_, dropped) = open_answering(&mut editor(plugin.editor()), move |_| {
        Rc::strong_count(&kept) > 0
    });
    let (mut controller, processor) = activate(ctx, plugin);
    let mut calls = Calls::new();
    calls.active(&mut controller);
    trigger_controller(&mut controller, 0, trigger::EDITOR_CLOSED, None);
    assert_eq!(controller.take_notices(), [Notice::EditorClosed]);
    assert_eq!(Rc::strong_count(&answer), 1, "the app's answer is dropped");
    assert_eq!(calls.active(&mut controller), ended(ctx.format));
    assert!(dropped.get());
    assert!(!editor(controller.editor()).is_open());
    end(controller, processor);
}

/// The plugin said `closed(true)` and is deactivated before any take: the app's answer ends with the editor.
fn destroyed_then_deactivated(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    let answer = Rc::new(());
    let kept = Rc::clone(&answer);
    let (_, dropped) = open_answering(&mut editor(plugin.editor()), move |_| {
        Rc::strong_count(&kept) > 0
    });
    let (mut controller, processor) = activate(ctx, plugin);
    trigger_controller(&mut controller, 0, trigger::EDITOR_CLOSED, None);
    let mut plugin = deactivate(controller, processor);
    assert!(dropped.get());
    assert!(!editor(plugin.editor()).is_open());
    assert_eq!(Rc::strong_count(&answer), 1, "the app's answer is dropped");
    close(plugin);
}

/// Inside `Editor::defer_destroy` the take that gives the notice ends nothing: the app's `close` does.
fn destroyed_kept(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    let answer = Rc::new(());
    let kept = Rc::clone(&answer);
    let (_, dropped) = open_answering(&mut editor(plugin.editor()), move |_| {
        Rc::strong_count(&kept) > 0
    });
    let (mut controller, processor) = activate(ctx, plugin);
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
    assert_eq!(calls.active(&mut controller), ended(ctx.format));
    assert!(dropped.get());
    end(controller, processor);
}

/// The plugin said `closed(true)`, and the app closed the editor and opened it again before it read any notice.
fn closed_before(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    open(&mut editor(plugin.editor()));
    let (mut controller, processor) = activate(ctx, plugin);
    trigger_controller(&mut controller, 0, trigger::EDITOR_CLOSED, None);
    let mut shown = editor(controller.editor());
    shown.close();
    let (_, dropped) = open(&mut shown);
    assert_eq!(controller.take_notices(), []);
    assert!(editor(controller.editor()).is_open());
    assert!(!dropped.get());
    end(controller, processor);
}

fn lost(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    let (_, dropped) = open(&mut editor(plugin.editor()));
    let (mut controller, processor) = activate(ctx, plugin);
    trigger_controller(&mut controller, 0, trigger::EDITOR_LOST, None);
    assert_eq!(controller.take_notices(), [Notice::EditorClosed]);
    assert!(editor(controller.editor()).is_open());
    assert!(!dropped.get());
    end(controller, processor);
}

fn refused_show(ctx: &Ctx<'_>) {
    let mut plugin = plugin(ctx);
    trigger_plugin(&mut plugin, 0, trigger::EDITOR_REFUSE_SHOW);
    let mut calls = Calls::new();
    let (window, handle, dropped) = window();
    editor(plugin.editor())
        .open_in(window, 2.0, |_| true)
        .try_recv()
        .expect("open");
    assert_eq!(calls.of(&mut plugin), opened(ctx.format, handle));
    assert!(editor(plugin.editor()).is_open());
    assert!(!dropped.get());
    close(plugin);
}

/// A panic in the app's answer is caught, counted and answered no.
fn panicking_answer(ctx: &Ctx<'_>) {
    let (mut controller, processor) = activate(ctx, plugin(ctx));
    open_answering(&mut editor(controller.editor()), |_| {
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
