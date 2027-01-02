//! The plugins' editors, each in a window of the server's: its own, or one inside a window of the
//! app's.
//!
//! The order of the calls is `gui.h`'s and the SDK's sample host's, which `tutti-plugin-host`
//! follows inside its `open_sized`: the editor is made and given the scale, asked for its size and
//! whether it resizes, the window is given that size, the editor is put in it, and then the window
//! is shown. It goes the other way round at the end: the editor first, then the window.
//!
//! A window of the server's own is the server's to size. One inside the app's has the app's size:
//! the plugin's resize is answered no and told to the app, which gives the new size with
//! `set_size`, as a host that cannot answer at once does in process.
//!
//! The server in the app's process has no window: its editor is in a container in a view of the
//! app's ([`EditorPlace::View`]), which follows the size of the unit's view at once, while the app
//! still gives its window the size as for one inside a window of its.

use std::cell::{Cell, RefCell};
use std::io;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use raw_window_handle::{HandleError, HasWindowHandle, WindowHandle};
use tutti_plugin_host::web_time::Instant;
use tutti_plugin_host::{Controller, Editor, EditorSize};
use tutti_plugin_types::Reply;
use tutti_plugin_types::{
    Error, ErrorKind, InstanceId, MenuAction, Notice, RestartReasons, TryWaitError,
};
use tutti_plugin_wire::{Answer, Ask, Message, Parent};

use crate::os::{self, Event, WindowId};
use crate::plugins::{Editors, Instance, Plugins, State, closed};

/// The window of one plugin's editor, as the server and the plugin's own resizes reach it.
#[derive(Default)]
pub(super) struct EditorWindow {
    /// While the editor is open.
    window: RefCell<Option<Rc<EditorPlace>>>,
    /// The size the plugin last asked of an editor inside the app's window, until the app is told.
    requested_size: Cell<Option<EditorSize>>,
    /// The reload asked for by a unit whose process ended, which the app is told after its
    /// editor has closed.
    pub(super) reload_after_close: Cell<Option<RestartReasons>>,
    /// A container in a view of the app's is out of `window` and its editor is being closed: a
    /// reload asked for now still waits for the close.
    is_closing_view: Cell<bool>,
}

#[cfg(all(target_os = "macos", feature = "in-app"))]
impl EditorWindow {
    /// The window and what it is, in words.
    pub(super) fn describe(&self) -> String {
        let Ok(window) = self.window.try_borrow() else {
            return "editor in use".to_owned();
        };
        match window.as_ref() {
            Some(window) => format!("editor in window {}, {}", window.id(), window.in_words()),
            None => "no editor".to_owned(),
        }
    }
}

pub(super) type Slot = Rc<EditorWindow>;

/// Where an editor is opened.
pub(super) enum EditorPlacement<'a> {
    /// In a window of the server's own, with this title.
    OwnWindow(&'a str),
    /// In a window inside the app's, at the app's scale.
    InParent(Parent, f64),
}

/// What an editor is in.
pub(super) enum EditorPlace {
    /// A window of the server's, its own or inside the app's.
    Window(os::Window),
    /// A container in a view of the app's.
    #[cfg(all(target_os = "macos", feature = "in-app"))]
    View(os::views::ContainerView),
}

/// An [`EditorPlacement`] before anything is made for it. A view of the app's is taken at once, so
/// that it is let go of however the open goes.
enum Claimed<'a> {
    OwnWindow(&'a str),
    InParent(Parent, f64),
    #[cfg(all(target_os = "macos", feature = "in-app"))]
    InView(Result<os::views::KeptView, Error>, f64),
}

impl Editors {
    fn claim<'a>(&mut self, placement: EditorPlacement<'a>) -> Claimed<'a> {
        match placement {
            EditorPlacement::OwnWindow(title) => Claimed::OwnWindow(title),
            EditorPlacement::InParent(parent, scale) => {
                #[cfg(all(target_os = "macos", feature = "in-app"))]
                if let (Editors::Views(views), Parent::AppKit(number)) = (self, parent) {
                    return Claimed::InView(views.take(number), scale);
                }
                Claimed::InParent(parent, scale)
            }
        }
    }

    /// Makes what the claimed editor is to be in.
    fn make(&mut self, claimed: Claimed<'_>) -> Result<EditorPlace, Error> {
        let failed = |e: io::Error| {
            let kind = match e.kind() {
                io::ErrorKind::InvalidInput => ErrorKind::InvalidInput,
                _ => ErrorKind::Unsupported,
            };
            Error::new(kind, format!("open: {e}"))
        };
        match (self, claimed) {
            (Editors::Windows(windows), Claimed::OwnWindow(title)) => windows
                .create(title)
                .map(EditorPlace::Window)
                .map_err(failed),
            (Editors::Windows(windows), Claimed::InParent(parent, _)) => windows
                .create_inside(parent)
                .map(EditorPlace::Window)
                .map_err(failed),
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            (Editors::Views(views), Claimed::InView(view, _)) => {
                views.create_inside(view?).map(EditorPlace::View)
            }
            // Only a server in the app can be asked for what it does not make.
            #[cfg(feature = "in-app")]
            _ => Err(Error::new(
                ErrorKind::Unsupported,
                "open: this server makes no window",
            )),
        }
    }

    /// The next thing that happened to a window or a container.
    fn poll(&mut self) -> Option<(WindowId, Event)> {
        match self {
            Editors::Windows(windows) => windows.poll(),
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            Editors::Views(views) => views.poll(),
            #[cfg(all(not(target_os = "macos"), feature = "in-app"))]
            Editors::None => None,
        }
    }
}

impl EditorPlace {
    fn id(&self) -> WindowId {
        match self {
            EditorPlace::Window(window) => window.id(),
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(view) => view.id(),
        }
    }

    /// Whether the app lays it out.
    fn inside(&self) -> bool {
        match self {
            EditorPlace::Window(window) => window.inside(),
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(_) => true,
        }
    }

    /// Calls the plugin as the window needs the thread.
    fn within<R>(&self, call: impl FnOnce() -> R) -> R {
        match self {
            EditorPlace::Window(window) => window.within(call),
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(_) => call(),
        }
    }

    fn scale(&self) -> f64 {
        match self {
            EditorPlace::Window(window) => window.scale(),
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(_) => 1.0,
        }
    }

    fn resize(&self, size: EditorSize) -> bool {
        match self {
            EditorPlace::Window(window) => window.resize(size),
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(view) => view.resize(size),
        }
    }

    /// Takes the size the unit's view gave itself, ahead of the app.
    #[cfg_attr(
        not(all(target_os = "macos", feature = "in-app")),
        allow(unused_variables)
    )]
    fn follow(&self, size: EditorSize) {
        match self {
            EditorPlace::Window(_) => {}
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(view) => {
                view.resize(size);
            }
        }
    }

    /// Takes the app's `size` through `editor`: a window before the editor, so that it draws in
    /// one that is as large, and a container after it, once the editor has taken the size.
    fn set_size(&self, editor: &mut Editor<'_>, size: EditorSize) -> Result<(), Error> {
        match self {
            EditorPlace::Window(window) => {
                window.resize(size);
                editor.set_size(size)
            }
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(view) => editor.set_size(size).inspect(|()| {
                view.resize(size);
            }),
        }
    }

    /// Whether it is a container in a view of the app's.
    fn is_view(&self) -> bool {
        !matches!(self, EditorPlace::Window(_))
    }

    fn in_words(&self) -> &'static str {
        match self {
            EditorPlace::Window(_) => "a window of the server's",
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(view) if view.is_in_window() => "a container in a window",
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(_) => "a container in no window",
        }
    }

    /// Whether it is in a view of the app's whose window is closing and has not been attended to.
    fn is_closing(&self) -> bool {
        match self {
            EditorPlace::Window(_) => false,
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(view) => view.is_closing(),
        }
    }

    /// Before the editor in it is closed.
    fn begin_close(&self) {
        match self {
            EditorPlace::Window(_) => {}
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(view) => view.begin_close(),
        }
    }

    fn set_resizable(&self, resizable: bool) {
        match self {
            EditorPlace::Window(window) => window.set_resizable(resizable),
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(_) => {}
        }
    }

    fn resizable(&self) -> bool {
        match self {
            EditorPlace::Window(window) => window.resizable(),
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(_) => false,
        }
    }

    fn correct_size(&self, outside: EditorSize, size: EditorSize) {
        match self {
            EditorPlace::Window(window) => window.correct_size(outside, size),
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(view) => {
                view.resize(size);
            }
        }
    }

    fn show(&self) {
        match self {
            EditorPlace::Window(window) => window.show(),
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(_) => {}
        }
    }
}

impl HasWindowHandle for EditorPlace {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        match self {
            EditorPlace::Window(window) => window.window_handle(),
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            EditorPlace::View(view) => view.window_handle(),
        }
    }
}

/// An editor that is being opened, in its window that is not shown yet. An Audio Unit's view is
/// there only after the main loop has run.
pub(super) struct PendingOpen {
    id: InstanceId,
    call: u64,
    reply: Reply<()>,
    /// When the plugin was asked.
    since: Instant,
    /// When to look at the reply although nothing has woken the server.
    look_again: Option<Instant>,
    /// Whether the plugin may be asked again, as only one whose open wants a look is.
    can_ask_again: bool,
}

/// How long a plugin may take to make its editor: an open that is not answered by then fails, and
/// the plugin is left as it was. Without it an Audio Unit that never makes its view would keep the
/// open waiting until the app's limit for a long call ends the whole connection.
const OPEN_LIMIT: Duration = Duration::from_secs(30);

/// [`OPEN_LIMIT`], or what a trial has put in its place.
static OPEN_LIMIT_MILLIS: AtomicU64 = AtomicU64::new(OPEN_LIMIT.as_millis() as u64);

/// The opens of this program's servers that asked their plugin more than once for its editor.
static OPENS_ASKED_AGAIN: AtomicU64 = AtomicU64::new(0);

/// [`OPENS_ASKED_AGAIN`], for a trial to print.
#[cfg(all(target_os = "macos", feature = "in-app"))]
pub(crate) fn opens_asked_again() -> u64 {
    OPENS_ASKED_AGAIN.load(Ordering::Relaxed)
}

fn open_limit() -> Duration {
    Duration::from_millis(OPEN_LIMIT_MILLIS.load(Ordering::Relaxed))
}

/// Puts another limit on the opens of this program's servers, for a trial; `None` for the usual
/// one.
#[cfg(all(target_os = "macos", feature = "in-app"))]
pub(crate) fn set_open_limit(limit: Option<Duration>) {
    let limit = limit.unwrap_or(OPEN_LIMIT).as_millis();
    OPEN_LIMIT_MILLIS.store(limit.try_into().unwrap_or(u64::MAX), Ordering::Relaxed);
}

#[cfg(all(target_os = "macos", feature = "in-app"))]
impl PendingOpen {
    pub(super) fn describe(&self) -> (u64, InstanceId, Duration) {
        (self.call, self.id, self.since.elapsed())
    }
}

/// The most events of the windows taken in one pass.
const MAX_WINDOW_EVENTS: usize = 100;

/// What a plugin's resize of its editor does. A window of the server's own takes the size at once,
/// and the plugin is told whether it did; for one inside the app's the answer is no, and the size
/// is kept for the app.
pub(super) fn resize(slot: Slot) -> impl FnMut(EditorSize) -> bool + 'static {
    move |size| match slot.window.borrow().as_ref() {
        Some(window) if window.inside() => {
            slot.requested_size.set(Some(size));
            false
        }
        Some(window) => window.resize(size),
        None => false,
    }
}

impl Instance {
    /// `None` for a plugin without one, and once the app has dropped the controller.
    pub(super) fn editor(&mut self) -> Option<Editor<'_>> {
        match &mut self.state {
            State::Inactive(plugin) => plugin.editor(),
            State::Active(active) => active.controller.as_mut()?.editor(),
        }
    }
}

impl Plugins {
    fn editor(&mut self, id: InstanceId) -> Option<Editor<'_>> {
        self.plugins.get_mut(&id)?.editor()
    }

    fn window(&self, id: InstanceId) -> Option<Rc<EditorPlace>> {
        self.plugins.get(&id)?.window.window.borrow().clone()
    }

    /// Calls `f` on the editor of `id` with the thread as its window needs it.
    fn with_editor<R>(
        &mut self,
        id: InstanceId,
        f: impl FnOnce(&mut Editor<'_>) -> R,
    ) -> Option<R> {
        let window = self.window(id);
        let mut editor = self.editor(id)?;
        Some(match window {
            Some(window) => window.within(|| f(&mut editor)),
            None => f(&mut editor),
        })
    }

    /// Runs a menu's item with the thread as the editor's window needs it, since the item may make
    /// windows.
    pub(super) fn run_menu_item(
        &mut self,
        id: InstanceId,
        action: MenuAction,
    ) -> Result<Answer, Error> {
        let window = self.window(id);
        let instance = self
            .plugins
            .get_mut(&id)
            .ok_or_else(|| closed("run_menu_item"))?;
        let mut run = || match &mut instance.state {
            State::Inactive(plugin) => plugin.run_menu_item(action),
            State::Active(active) => active.controller()?.run_menu_item(action),
        };
        match window {
            Some(window) => window.within(run),
            None => run(),
        }
        .map(|()| Answer::Done)
    }

    fn instance_of_window(&self, window: WindowId) -> Option<InstanceId> {
        self.plugins.iter().find_map(|(&id, instance)| {
            let slot = instance.window.window.borrow();
            (slot.as_ref()?.id() == window).then_some(id)
        })
    }

    /// Starts to open the editor of `id`, and answers `call` once it is open.
    pub(super) fn open_editor(
        &mut self,
        id: InstanceId,
        call: u64,
        place: EditorPlacement<'_>,
    ) -> Result<(), Error> {
        let claimed = self.fronted.editors.claim(place);
        let instance = self.plugins.get_mut(&id).ok_or_else(|| closed("open"))?;
        let slot = Rc::clone(&instance.window);
        let Some(mut editor) = instance.editor() else {
            return Err(Error::new(
                ErrorKind::Unsupported,
                "open: the plugin has no editor",
            ));
        };
        // A window without an editor is one that is yet to be closed.
        if editor.is_open() || slot.window.borrow().is_some() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "open: the editor is open already",
            ));
        }
        let requested_scale = match claimed {
            Claimed::OwnWindow(_) => None,
            Claimed::InParent(_, scale) => Some(scale),
            #[cfg(all(target_os = "macos", feature = "in-app"))]
            Claimed::InView(_, scale) => Some(scale),
        };
        // Making a container calls into the app, which the connection's turn already allows for:
        // a run of the loop from in there is a nested one, which does not reach this connection.
        let window = Rc::new(self.fronted.editors.make(claimed)?);
        // There before the plugin is called: it may resize from inside any call.
        *slot.window.borrow_mut() = Some(Rc::clone(&window));
        slot.requested_size.set(None);
        let reply = window.within(|| {
            let scale = requested_scale.unwrap_or_else(|| window.scale());
            let sized = Rc::clone(&window);
            editor.open_sized(
                Rc::clone(&window),
                scale,
                resize(Rc::clone(&slot)),
                move |size, resizable| {
                    sized.set_resizable(resizable);
                    sized.resize(size);
                },
            )
        });
        let since = Instant::now();
        // Asked of the editor at hand: getting a plugin's editor anew calls into the plugin.
        let look_again = editor.look_again_at();
        self.pending_opens.push(PendingOpen {
            id,
            call,
            reply,
            since,
            look_again,
            can_ask_again: look_again.is_some(),
        });
        // The window of an open that failed goes before the app is told.
        drop(window);
        self.finish_opens();
        Ok(())
    }

    /// Takes the editors that are open now, and answers their opens; true when there was one.
    pub(super) fn finish_opens(&mut self) -> bool {
        let mut any = false;
        for mut opening in std::mem::take(&mut self.pending_opens) {
            let id = opening.id;
            let answer = match self.window(id) {
                // The unit's view may be there at once, before a close of the window is attended
                // to: the open is left to that close, which fails it.
                Some(window) if window.is_closing() || self.editors_to_close.contains(&id) => {
                    // No look follows: a time that has come would keep the loop awake.
                    opening.look_again = None;
                    self.pending_opens.push(opening);
                    continue;
                }
                Some(window) => match window.within(|| opening.reply.try_wait()) {
                    Err(TryWaitError::Pending) if opening.since.elapsed() < open_limit() => {
                        if opening.can_ask_again {
                            opening.look_again = self
                                .editor(id)
                                .and_then(|mut editor| editor.look_again_at());
                        }
                        self.pending_opens.push(opening);
                        continue;
                    }
                    Err(TryWaitError::Pending) => Err(self.give_up_open(id)),
                    Ok(()) => self.finish_open(id, &window),
                    Err(TryWaitError::Failed(error)) => Err(error),
                },
                None => Err(closed("open")),
            };
            any = true;
            if opening.can_ask_again
                && self
                    .editor(id)
                    .is_some_and(|mut editor| editor.request_count() > 1)
            {
                OPENS_ASKED_AGAIN.fetch_add(1, Ordering::Relaxed);
            }
            if answer.is_err()
                && let Some(instance) = self.plugins.get(&id)
            {
                let left = instance.window.window.borrow_mut().take();
                drop(left);
                instance.window.requested_size.set(None);
            }
            self.send_notices(id);
            self.send_answer("open", opening.call, id, answer);
        }
        any
    }

    /// When the first of the pending opens is to be looked at again or given up, for the main loop
    /// to wake then.
    pub(super) fn open_deadline(&self) -> Option<Instant> {
        let limit = open_limit();
        self.pending_opens
            .iter()
            .flat_map(|opening| [Some(opening.since + limit), opening.look_again])
            .flatten()
            .min()
    }

    /// Closes the editor that the plugin has not made in time, and says why its open fails.
    fn give_up_open(&mut self, id: InstanceId) -> Error {
        let place = self
            .window(id)
            .map_or("no window", |window| window.in_words());
        let mut what = format!(
            "open: the plugin did not make its editor within {:?}, for {place}",
            open_limit()
        );
        if let Some(mut editor) = self.editor(id) {
            if let Some(trace) = editor.open_trace() {
                what = format!("{what} ({trace})");
            }
            editor.close();
        }
        Error::new(ErrorKind::TimedOut, what)
    }

    /// Lays out and shows the window of an editor that has opened.
    fn finish_open(&mut self, id: InstanceId, window: &Rc<EditorPlace>) -> Result<Answer, Error> {
        let mut editor = self.editor(id).ok_or_else(|| closed("open"))?;
        let answer = window.within(|| {
            window.set_resizable(editor.can_resize());
            // What it is now, attached: a plugin without a size before has one, and one may have changed it.
            let size = editor.size();
            if let Ok(size) = size {
                window.resize(size);
            }
            // The app is to give its window the size, so it has to be told one.
            if window.inside() {
                size.map(Answer::EditorSize).inspect_err(|_| editor.close())
            } else {
                Ok(Answer::Done)
            }
        })?;
        window.show();
        self.send_message(&Message::Editor {
            plugin: id,
            open: true,
            ended: Vec::new(),
        });
        Ok(answer)
    }

    /// Fails for an editor in a window of the server's own, which the app does not lay out.
    fn require_app_parent(&self, call: &str, id: InstanceId) -> Result<(), Error> {
        match self.window(id) {
            Some(window) if !window.inside() => Err(Error::new(
                ErrorKind::InvalidInput,
                format!(
                    "{call}: the editor is in a window of the server's, which sizes it and tells it the scale"
                ),
            )),
            _ => Ok(()),
        }
    }

    /// The calls the app lays an editor out with.
    pub(super) fn handle_size_request(
        &mut self,
        id: InstanceId,
        ask: &Ask<'_>,
    ) -> Result<Answer, Error> {
        let name = ask.name();
        if !self.plugins.contains_key(&id) {
            return Err(closed(name));
        }
        let none = || {
            Error::new(
                ErrorKind::Unsupported,
                format!("{name}: the plugin has no editor"),
            )
        };
        match *ask {
            Ask::EditorSize => self
                .with_editor(id, |editor| editor.size())
                .ok_or_else(none)?
                .map(Answer::EditorSize),
            Ask::EditorCanResize => Ok(Answer::EditorCanResize(
                self.with_editor(id, |editor| editor.can_resize())
                    .unwrap_or(false),
            )),
            Ask::EditorAdjustSize { size } => {
                self.require_app_parent(name, id)?;
                self.with_editor(id, |editor| editor.adjust_size(size))
                    .ok_or_else(none)?
                    .map(Answer::EditorSize)
            }
            Ask::EditorSetSize { size } => {
                self.require_app_parent(name, id)?;
                let window = self.window(id);
                self.with_editor(id, |editor| match &window {
                    // The app's window has the size already.
                    Some(window) => window.set_size(editor, size),
                    None => editor.set_size(size),
                })
                .ok_or_else(none)?
                .map(|()| Answer::Done)
            }
            Ask::EditorSetScale { scale } => {
                self.require_app_parent(name, id)?;
                self.with_editor(id, |editor| editor.set_scale(scale))
                    .ok_or_else(none)?
                    .map(|()| Answer::Done)
            }
            _ => Err(Error::new(
                ErrorKind::InvalidInput,
                format!("{name}: not a call of the editor's layout"),
            )),
        }
    }

    /// Records that the editor of `id` is closed, for [`finish`](Plugins::finish) to end.
    fn report_editor_closed(&mut self, id: InstanceId) {
        if !self.editors_to_close.contains(&id) {
            self.editors_to_close.push(id);
        }
    }

    /// Ends the editor of `id` and takes its window down. Not inside a wait
    /// ([`Served`](crate::os::Served)).
    pub(super) fn close_editor(&mut self, id: InstanceId) {
        let slot = self.plugins.get(&id).map(|i| Rc::clone(&i.window));
        self.take_down_editor(id);
        if let Some(reasons) = slot.and_then(|slot| slot.reload_after_close.take()) {
            self.send_closed(id, vec![Notice::Restart(reasons)]);
        }
    }

    /// Closes the editor of `id`, which ended on the server's side: by its window, its plugin or
    /// its unit. The app is told once, and not of one that never was open, whose open fails
    /// instead. A reload that waited for the close follows.
    pub(super) fn close_ended_editor(&mut self, id: InstanceId) {
        let Some(slot) = self.plugins.get(&id).map(|i| Rc::clone(&i.window)) else {
            return;
        };
        let mut notices = Vec::new();
        if self.take_down_editor(id) {
            notices.push(Notice::EditorClosed);
        }
        notices.extend(slot.reload_after_close.take().map(Notice::Restart));
        if !notices.is_empty() {
            self.send_closed(id, notices);
        }
    }

    fn send_closed(&mut self, plugin: InstanceId, notices: Vec<Notice>) {
        self.send_message(&Message::Notices {
            plugin,
            notices,
            turns: Vec::new(),
        });
    }

    /// Closes the editor of `id` and takes its window down; true when it was open.
    fn take_down_editor(&mut self, id: InstanceId) -> bool {
        let Some(instance) = self.plugins.get_mut(&id) else {
            return false;
        };
        // Out of the slot first: a resize from inside the close is refused.
        let Some(window) = instance.window.window.borrow_mut().take() else {
            return false;
        };
        let slot = Rc::clone(&instance.window);
        slot.requested_size.set(None);
        slot.is_closing_view.set(window.is_view());
        window.begin_close();
        if let Some(mut editor) = instance.editor() {
            window.within(|| editor.close());
        }
        drop(window);
        // One that was still opening never was open.
        if let Some(i) = self
            .pending_opens
            .iter()
            .position(|opening| opening.id == id)
        {
            let opening = self.pending_opens.remove(i);
            let what = "open: the editor was closed before it was open";
            self.send_answer(
                "open",
                opening.call,
                id,
                Err(Error::new(ErrorKind::Gone, what)),
            );
            slot.is_closing_view.set(false);
            return false;
        }
        // The ends of the gestures the editor left open, which nothing else may send for a while
        // when the editor's window or the plugin closed it.
        self.send_notices(id);
        slot.is_closing_view.set(false);
        // Those of one that the plugin said was destroyed, ended at a take before, among them.
        let ended = match self
            .plugins
            .get_mut(&id)
            .map(|instance| &mut instance.state)
        {
            Some(State::Active(active)) => active
                .controller
                .as_mut()
                .map(Controller::take_ended_gestures)
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        self.send_message(&Message::Editor {
            plugin: id,
            open: false,
            ended,
        });
        true
    }

    /// Does what `notices` of `id` ask of its window, and drops those that were the server's alone
    /// to answer.
    pub(super) fn editor_notices(&mut self, id: InstanceId, notices: &mut Vec<Notice>) {
        let asked = self
            .plugins
            .get(&id)
            .and_then(|instance| instance.window.requested_size.take());
        if let Some(size) = asked
            && !notices.iter().any(|n| matches!(n, Notice::EditorResize(_)))
        {
            notices.push(Notice::EditorResize(size));
        }
        notices.retain(|notice| match *notice {
            // One asked off the main thread, not through the resize of the load, is answered here for a window of the
            // server's own. One inside the app's is the app's to answer.
            Notice::EditorResize(size) => match self.window(id) {
                Some(window) if window.inside() => {
                    window.follow(size);
                    true
                }
                Some(window) => {
                    if window.resize(size)
                        && let Some(mut editor) = self.editor(id)
                    {
                        let _ = editor.set_size(size);
                    }
                    false
                }
                None => false,
            },
            // `gui.h`: after `closed` the host closes, and destroys an editor the plugin says is destroyed. The client
            // is told once that is done.
            // With no window there is nothing left to close, and the app has been told, or
            // closed it itself.
            Notice::EditorClosed => {
                if self.window(id).is_some() {
                    self.report_editor_closed(id);
                }
                false
            }
            // A unit whose process ended asks to be loaded again. A view of it in the app's
            // shows nothing more: the editor closes first, and the app is told in that order.
            Notice::Restart(reasons)
                if reasons.contains(RestartReasons::RELOAD)
                    && (self.window(id).is_some_and(|window| window.is_view())
                        || self
                            .plugins
                            .get(&id)
                            .is_some_and(|i| i.window.is_closing_view.get())) =>
            {
                if let Some(instance) = self.plugins.get(&id) {
                    instance.window.reload_after_close.set(Some(reasons));
                }
                if self.window(id).is_some() {
                    self.report_editor_closed(id);
                }
                false
            }
            Notice::EditorRequested => {
                if let Some(window) = self.window(id) {
                    window.show();
                }
                true
            }
            _ => true,
        });
    }

    /// Takes what happened to the windows since the last look; true when there may be more.
    pub(crate) fn windows(&mut self) -> bool {
        for _ in 0..MAX_WINDOW_EVENTS {
            let Some((window, event)) = self.fronted.editors.poll() else {
                return false;
            };
            let key = matches!(event, Event::Key(_));
            if !self.event(window, event)
                && key
                && let Editors::Windows(windows) = &mut self.fronted.editors
            {
                windows.unhandled(window);
            }
        }
        true
    }

    /// Tells the plugin of `window` what happened to it; true for a key the plugin took.
    pub(crate) fn event(&mut self, window: WindowId, event: Event) -> bool {
        let Some(id) = self.instance_of_window(window) else {
            return false;
        };
        let inside = self.window(id).is_some_and(|window| window.inside());
        let handled = match event {
            Event::Close => {
                self.report_editor_closed(id);
                false
            }
            // The app sizes a window inside its own and tells its scale.
            Event::Resized(_) | Event::Scale(_) if inside => false,
            Event::Resized(asked) => {
                let size = self.sizing(window, asked);
                if let Some(window) = self.window(id) {
                    if size != asked {
                        window.correct_size(asked, size);
                    }
                    if window.resizable()
                        && let Some(mut editor) = self.editor(id)
                    {
                        let _ = editor.set_size(size);
                    }
                }
                false
            }
            Event::Scale(scale) => {
                if let Some(window) = self.window(id)
                    && let Some(mut editor) = self.editor(id)
                    && editor.set_scale(scale).is_ok()
                    && let Ok(size) = editor.size()
                {
                    window.resize(size);
                }
                false
            }
            Event::Focus(focused) => {
                self.with_editor(id, |editor| editor.set_focused(focused));
                false
            }
            Event::Key(event) => self
                .with_editor(id, |editor| editor.key(&event))
                .unwrap_or(false),
        };
        // What the plugin raised on this thread runs no wake.
        self.send_notices(id);
        handled
    }

    /// The size the window is to have, its user asking for `asked`: the plugin's nearest
    /// (`can_resize`, `adjust_size`), or the one it has when it does not resize.
    pub(crate) fn sizing(&mut self, window: WindowId, asked: EditorSize) -> EditorSize {
        let Some(mut editor) = self
            .instance_of_window(window)
            .and_then(|id| self.editor(id))
        else {
            return asked;
        };
        if editor.can_resize() {
            editor.adjust_size(asked).unwrap_or(asked)
        } else {
            editor.size().unwrap_or(asked)
        }
    }
}
