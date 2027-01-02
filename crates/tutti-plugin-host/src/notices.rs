//! What a plugin told its host: the take of an active plugin, and the counts of its main side.
//!
//! A format answers a take as [`PendingNotices`], the same flags for both; the layer merges takes
//! and turns them into [`Notice`]s. The layer keeps nothing but the flags an activation took and
//! could not satisfy.

use crate::processor::encode_tail;
use std::sync::atomic::Ordering;
use tutti_plugin_types::Report;
use tutti_plugin_types::turn_table;
use tutti_plugin_types::{
    ControlPageId, ControllerCounts, EditorSize, MenuRequest, Notice, Notices, RestartReasons,
};
use tutti_units::Tail;

use tutti_rt_seqlock::WriteGuard;

use crate::edits::Edits;
use crate::format::{FormatPlugin, Loaded, each_format};
use crate::reports::drain_notices;
use crate::{Controller, Plugin};

/// The notices raised and not yet returned, as flags.
#[derive(Debug, Clone, Default)]
pub(crate) struct PendingNotices {
    /// A restart was asked for, whether or not [`reasons`](Self::reasons) says why.
    pub(crate) restart: bool,
    pub(crate) reasons: RestartReasons,
    pub(crate) ports_renamed: bool,
    pub(crate) note_names: bool,
    pub(crate) programs: bool,
    pub(crate) control_pages: bool,
    /// The page the plugin suggested last.
    pub(crate) control_page: Option<ControlPageId>,
    /// The last [`Notice::PresetLoaded`] and [`Notice::PresetFailed`]: one of each, however often
    /// the plugin says.
    pub(crate) preset_loaded: Option<Notice>,
    pub(crate) preset_failed: Option<Notice>,
    /// The last context menu asked for. The layer's own: the bindings' hosts hear it.
    pub(crate) menu: Option<MenuRequest>,
    pub(crate) values: bool,
    pub(crate) info: bool,
    /// The [`Notice::ParamClearRequested`]s, one per parameter.
    pub(crate) param_clears: Notices,
    pub(crate) tail: bool,
    pub(crate) state_dirty: bool,
    pub(crate) process: bool,
    /// CLAP `params.request_flush`.
    pub(crate) flush: bool,
    pub(crate) editor: bool,
    /// The size asked for off the main thread.
    pub(crate) editor_resize: Option<EditorSize>,
    /// CLAP `gui.closed`.
    pub(crate) editor_closed: bool,
    /// Timers or descriptors were registered or unregistered.
    pub(crate) run_loop: bool,
    /// CLAP `request_callback`: a main-thread call is due. It is no notice, and the binding says
    /// it at every take until the call is made, so it is not kept.
    pub(crate) callback: bool,
}

impl PendingNotices {
    pub(crate) fn merge(&mut self, other: PendingNotices) {
        self.restart |= other.restart;
        self.reasons |= other.reasons;
        self.ports_renamed |= other.ports_renamed;
        self.note_names |= other.note_names;
        self.programs |= other.programs;
        self.control_pages |= other.control_pages;
        self.control_page = other.control_page.or(self.control_page);
        self.preset_loaded = other.preset_loaded.or(self.preset_loaded.take());
        self.preset_failed = other.preset_failed.or(self.preset_failed.take());
        self.menu = other.menu.or(self.menu.take());
        self.values |= other.values;
        self.info |= other.info;
        self.param_clears.add_lost(other.param_clears.losses());
        self.param_clears.extend(other.param_clears);
        self.tail |= other.tail;
        self.state_dirty |= other.state_dirty;
        self.process |= other.process;
        self.flush |= other.flush;
        self.editor |= other.editor;
        self.editor_resize = other.editor_resize.or(self.editor_resize);
        self.editor_closed |= other.editor_closed;
        self.run_loop |= other.run_loop;
        self.callback |= other.callback;
    }

    /// What is left of notices raised before an activation read the plugin: a reload, which no
    /// activation does, and what an activation reads nothing of.
    pub(crate) fn before_activation(self) -> PendingNotices {
        PendingNotices {
            reasons: self.reasons & RestartReasons::RELOAD,
            note_names: self.note_names,
            programs: self.programs,
            control_pages: self.control_pages,
            control_page: self.control_page,
            param_clears: self.param_clears,
            preset_loaded: self.preset_loaded,
            preset_failed: self.preset_failed,
            menu: self.menu,
            state_dirty: self.state_dirty,
            process: self.process,
            flush: self.flush,
            editor: self.editor,
            editor_resize: self.editor_resize,
            editor_closed: self.editor_closed,
            run_loop: self.run_loop,
            ..PendingNotices::default()
        }
    }

    /// What is left of notices raised while the plugin was activated, before its latency and tail
    /// were read. The ports and parameters were read earlier, so what was said of them stays.
    pub(crate) fn during_activation(self) -> PendingNotices {
        PendingNotices {
            reasons: self.reasons - RestartReasons::LATENCY,
            tail: false,
            ..self
        }
    }

    /// The notices, in a take's order. `tail` is the tail to tell, when it changed.
    pub(crate) fn notices(self, tail: Option<Tail>) -> Vec<Notice> {
        let restart = self.restart || !self.reasons.is_empty();
        [
            restart.then_some(Notice::Restart(self.reasons)),
            (self.values || self.info).then_some(Notice::ParamsChanged {
                values: self.values,
                info: self.info,
            }),
            self.ports_renamed.then_some(Notice::PortsRenamed),
            self.note_names.then_some(Notice::NoteNamesChanged),
            self.programs.then_some(Notice::ProgramsChanged),
            self.control_pages.then_some(Notice::ControlPagesChanged),
            self.control_page.map(Notice::ControlPageSuggested),
            self.preset_loaded,
            self.preset_failed,
            self.menu.map(Notice::MenuRequested),
            tail.map(Notice::TailChanged),
            self.state_dirty.then_some(Notice::StateDirty),
            self.process.then_some(Notice::ProcessRequested),
            self.flush.then_some(Notice::FlushRequested),
            self.editor.then_some(Notice::EditorRequested),
            self.editor_resize.map(Notice::EditorResize),
            self.editor_closed.then_some(Notice::EditorClosed),
            self.run_loop.then_some(Notice::RunLoopChanged),
        ]
        .into_iter()
        .flatten()
        .chain(self.param_clears)
        .collect::<Notices>()
        .into_vec()
    }
}

impl Plugin {
    /// Takes what the plugin raised so far, as flags.
    pub(crate) fn take_raised(&mut self) -> PendingNotices {
        each_format!(&mut self.loaded, Loaded(plugin) => {
            let mut raised = FormatPlugin::take_raised(plugin);
            raised.menu = self.menus.take(|param, number| {
                // A plugin that fails to list its items still asks for the menu.
                FormatPlugin::menu_items(plugin, param, number).unwrap_or_default()
            });
            raised
        })
    }

    /// Returns what the plugin told your app since the last call, while it is inactive.
    ///
    /// Call it after you load the plugin, [restore](Self::restore) its state, serve its
    /// [`RunLoop`](crate::RunLoop) or deactivate it, and when the host's
    /// [`with_notify`](crate::Host::with_notify) function runs. Notices you do not take are kept:
    /// the first [`Controller::take_notices`] returns the ones that still matter after an
    /// activation.
    ///
    /// See [`Controller::take_notices`] for an example.
    ///
    /// # Details
    ///
    /// - After [`Notice::Restart`], read the [ports](Self::ports) again. An inactive plugin does
    ///   not have to be restarted, but if the reasons contain
    ///   [`RestartReasons::RELOAD`](crate::RestartReasons::RELOAD), close it and load it again.
    /// - If your user changed a parameter in the plugin's window ([`Notice::Edit`]), keep the
    ///   value: [set](Controller::set) it after the next activation, and add it to
    ///   [`State::pending`](crate::State::pending) of a state you save before that.
    /// - [`Notice::TailChanged`] is never returned, since an activation reads the tail anyway.
    /// - [`Notice::FlushRequested`] is never returned: see below.
    ///
    /// # CLAP
    ///
    /// A plugin that is not active asks for a flush to hand over what your user changed in its
    /// window. This call runs that flush, so the edits and gestures are [`Notice::Edit`]s here, as
    /// a VST 3 plugin's are. A value the plugin gives outside a gesture is an edit too. A gesture
    /// still open when the plugin is activated has no [`EditKind::End`](crate::EditKind::End).
    #[must_use = "a take consumes the plugin's edits and restart requests: dropping it loses them"]
    pub fn take_notices(&mut self) -> Vec<Notice> {
        crate::reply::drop_abandoned_entries();
        self.take_in(true);
        let mut raised = std::mem::take(&mut self.carried.raised);
        // A take returns the values as notices alone.
        let edits = std::mem::take(&mut *self.edits);
        raised.editor |= edits.editor;
        self.carried.notices_lost += raised.param_clears.losses();
        if raised.editor_closed {
            self.drop_answer_if_editor_closed();
        }
        // Those of the last activation that were not read came first.
        let mut notices = drain_notices(&mut self.carried.queued);
        notices.extend(raised.notices(None));
        notices.extend(edits.notices);
        notices
    }

    /// Returns the next thing the plugin says, or `None` if there is nothing now. It never waits.
    ///
    /// The stream is the one of
    /// [`Controller::try_next_report`](crate::Controller::try_next_report): what you had not read
    /// at a deactivation is here, in order, with a reading asked for and not yet given answered
    /// with what the plugin had at the end. The next activation goes on with what you leave.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::{Plugin, Report};
    ///
    /// fn read(plugin: &mut Plugin) {
    ///     while let Some(report) = plugin.try_next_report() {
    ///         if let Report::Notice(notice) = report {
    ///             println!("{notice:?}");
    ///         }
    ///     }
    /// }
    /// ```
    pub fn try_next_report(&mut self) -> Option<Report> {
        if let Some(report) = self.carried.queued.pop_front() {
            return Some(report);
        }
        let notices = self.take_notices();
        self.carried
            .queued
            .extend(notices.into_iter().map(Report::Notice));
        self.carried.queued.pop_front()
    }
}

impl Controller {
    /// Returns what the plugin told your app since the last call.
    ///
    /// A plugin cannot call your app directly when something changes. It leaves a [`Notice`], and
    /// your app picks it up here. This is how you learn that the plugin needs a restart, that its
    /// parameters changed, or that your user turned a knob in the plugin's window.
    ///
    /// Call it regularly on the main thread: after blocks, after other calls into the plugin, and
    /// when the host's [`with_notify`](crate::Host::with_notify) function runs. Do not rely on it
    /// alone, because some changes do not cause one. It never waits.
    ///
    /// Until you call it, or [`try_next_report`](Self::try_next_report):
    ///
    /// - you do not learn that the plugin needs a restart or changed its parameters or latency;
    /// - a CLAP plugin's main-thread work that it asked for does not run;
    /// - a VST 3 plugin's window does not follow the values the audio was given, and a knob your
    ///   user turns there is not sure to reach the audio.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_host::Controller;
    /// use tutti_plugin_host::{EditKind, Notice, RestartReasons};
    ///
    /// fn handle_notices(controller: &mut Controller) {
    ///     for notice in controller.take_notices() {
    ///         match notice {
    ///             Notice::Restart(reasons) if reasons.contains(RestartReasons::RELOAD) => {
    ///                 println!("close the plugin and load it again");
    ///             }
    ///             Notice::Restart(_) => println!("deactivate and activate the plugin"),
    ///             Notice::ParamsChanged { .. } => println!("read the parameters again"),
    ///             Notice::StateDirty => println!("mark the project as modified"),
    ///             Notice::Edit { id, kind: EditKind::Value(value) } => {
    ///                 println!("the user moved {id:?} to {value:?}");
    ///             }
    ///             _ => {}
    ///         }
    ///     }
    /// }
    /// # let _ = handle_notices;
    /// ```
    ///
    /// # Recording automation
    ///
    /// When your user moves a knob in the plugin's window, you get [`Notice::Edit`] with
    /// [`EditKind::Begin`](crate::EditKind::Begin), then [`Value`](crate::EditKind::Value), then
    /// [`End`](crate::EditKind::End). Start recording at `Begin` and stop at `End`. A `Value` can
    /// also come without a `Begin`.
    ///
    /// Changes between [`Notice::EditGroupBegin`] and [`Notice::EditGroupEnd`] belong together:
    /// make them one undo step.
    ///
    /// # Order
    ///
    /// Notices about the plugin come first, each at most once however often the plugin raised it.
    /// The edits follow. The notices about the plugin are in this order: [`Notice::Restart`],
    /// [`Notice::ParamsChanged`], [`Notice::ParamClearRequested`], [`Notice::PortsRenamed`],
    /// [`Notice::NoteNamesChanged`], [`Notice::ProgramsChanged`], [`Notice::ControlPagesChanged`],
    /// [`Notice::ControlPageSuggested`], [`Notice::PresetLoaded`], [`Notice::PresetFailed`],
    /// [`Notice::MenuRequested`], [`Notice::TailChanged`], [`Notice::StateDirty`],
    /// [`Notice::ProcessRequested`], [`Notice::FlushRequested`], [`Notice::EditorRequested`],
    /// [`Notice::EditorResize`], [`Notice::EditorClosed`], [`Notice::RunLoopChanged`].
    ///
    /// # Activating and deactivating
    ///
    /// - An activation reads the ports, parameters, latency and tail again. What the plugin raised
    ///   about these while it was inactive, and no take or
    ///   [`try_next_report`](Self::try_next_report) had gathered, is dropped; everything else it
    ///   raised is in the first call. A notice already gathered and not given stays, also one of
    ///   these.
    /// - Notices you have not taken when you deactivate the plugin stay with it: take them from
    ///   [`Plugin::take_notices`](crate::Plugin::take_notices) or
    ///   [`Plugin::try_next_report`](crate::Plugin::try_next_report). [`close`](Self::close) loses
    ///   them.
    ///
    /// # CLAP
    ///
    /// - Edits arrive with the audio, so call this after blocks and flushes. Several moves of a
    ///   parameter since the last call are reported as one, with only the latest `Value`, and
    ///   without an `End` while the last move is still going on.
    ///
    ///   If you already had the `Begin` of
    ///   a move that has ended and a new one is going on, you get its `End` and then a `Begin`.
    ///   Parameters are sorted by id.
    ///
    ///   A move that is still going on when the plugin is deactivated
    ///   gets no `End`.
    /// - An edit of a parameter that did not exist at activation is dropped, and counted in
    ///   [`Output::losses`](crate::Output::losses). Values the plugin writes outside a move are in
    ///   [`Output::params`](crate::Output::params) and not here.
    /// - This call runs the plugin's main-thread callback (`on_main_thread`) if the plugin asked
    ///   for it.
    /// - If the plugin says that its editor was destroyed, the editor is closed here. A plugin that
    ///   asks to hide its editor is refused, because the window is yours.
    /// - When the plugin reports that its values changed, for example after loading a preset, its
    ///   values take effect at once: values you set before, on either half, that it has not taken
    ///   are dropped. One you [set](Self::set) after the change stays. The
    ///   [`Processor`](crate::Processor) is not told when the change happened, so a value set there
    ///   after it and before this call, or before the next `set`, is dropped too.
    ///
    /// # VST 3
    ///
    /// - `Begin` and `End` are in the order the plugin made them. Of the values, you get the latest
    ///   one of each parameter, and the one at each `End`. Each new value is also sent to the
    ///   plugin's audio side, like one you [set](Self::set), and is [pending](Self::pending) until
    ///   it arrives there.
    /// - This call tells the plugin's window about values that changed in the last blocks, so knobs
    ///   follow your automation. A value you or your user set since then is not overwritten.
    /// - When the plugin reports that its values changed, for example after loading a preset,
    ///   values you set that were still [pending](Self::pending) are replaced by the plugin's own.
    /// - When the plugin's MIDI mapping changes, the new one applies from the next message you
    ///   push, and you also get [`Notice::ParamsChanged`].
    /// - Do not also read edits and commands through `as_vst3_mut`: this call takes them.
    /// - Some changes are [not reported](crate::limits).
    ///
    /// # Audio Units
    ///
    /// - Edits come from the unit as they are made, not with the audio. The moves of one parameter
    ///   are in order; the system does not keep the order between parameters.
    /// - A version 2 unit that takes a state or a preset reports every parameter as an edit with
    ///   its new value, a moment later. A version 3 unit reports changed values.
    /// - When the unit reports that its values changed, for example after loading a preset, values
    ///   set with [`Processor::set_value`](crate::Processor::set_value) that it has not taken are
    ///   dropped.
    /// - When its view changes size you get [`Notice::EditorResize`], and the function you gave to
    ///   [`Editor::open_in`](crate::Editor::open_in) is not called.
    /// - A unit whose process ended asks for a restart with
    ///   [`RestartReasons::RELOAD`](crate::RestartReasons::RELOAD).
    #[must_use = "a take consumes the plugin's edits and restart requests: dropping it loses them"]
    pub fn take_notices(&mut self) -> Vec<Notice> {
        crate::reply::drop_abandoned_entries();
        // Asked again from inside the call: left to the next take, so this one ends.
        self.collect_notices();
        if std::mem::take(&mut self.inner.notices.callback) {
            self.binding.on_main_thread();
            // What the call raised.
            self.collect_notices();
        }
        self.apply_notices();
        let raised = std::mem::take(&mut self.inner.notices);
        self.inner.notices.callback = raised.callback;
        self.inner.notices_lost += raised.param_clears.losses();
        if raised.editor_closed {
            self.drop_answer_if_editor_closed();
        }
        let tail = raised.tail.then(|| self.binding.tail());
        if let Some(tail) = tail {
            self.inner.tail.store(encode_tail(tail), Ordering::Relaxed);
        }
        // Those gathered for the stream and not given came first.
        let mut notices = self.inner.reporting.drain_notices();
        notices.append(&mut raised.notices(tail));
        notices.append(&mut self.inner.edits);
        notices
    }

    /// Takes what the plugin raised and keeps it for the take, a request for a main-thread call
    /// among it.
    pub(crate) fn collect_notices(&mut self) {
        let mut raised = self.binding.take_raised();
        let binding = &mut self.binding;
        // A plugin that fails to list its items still asks for the menu.
        raised.menu = self
            .inner
            .menus
            .take(|param, number| binding.menu_items(param, number).unwrap_or_default());
        self.keep(raised);
    }

    /// Keeps `raised` for the take.
    fn keep(&mut self, raised: PendingNotices) {
        self.inner.is_value_sync_pending |= raised.values;
        self.inner.is_flush_asked |= raised.flush;
        self.inner.notices.merge(raised);
    }

    /// Drops the values set before a values change the plugin has reported, so that one set next is
    /// newer than the change. For a plugin with no edit controller of its own.
    pub(crate) fn sync_param_rescan(&mut self) {
        let raised = self.binding.take_param_rescan();
        self.keep(raised);
        self.apply_values_change();
    }

    /// Reads what the plugin told so far, and keeps its notices for the take. A VST 3 edit
    /// controller that is an object of its own is brought up to date: a values change it raised is
    /// followed, and the values of the last blocks are told to it.
    pub(crate) fn sync_controller(&mut self) {
        self.collect_notices();
        self.apply_notices();
    }

    /// [`sync_controller`](Self::sync_controller) for what is collected already.
    fn apply_notices(&mut self) {
        // A block that a load did not wait for may have given the plugin an older value, over the
        // state's: the app is told to read the values again, and the controller takes what that
        // block says it gave.
        if self.inner.sender.take_late_block() {
            self.inner.notices.values = true;
            self.inner.sender.forget_controller();
        }
        // Before the values are followed: a value the controller has changed since an edit replaces the edit's.
        self.collect_edits();
        self.apply_values_change();
        // After the edits and a values change, so that what they brought is not overwritten. Not
        // while a late block runs: what it gave is for the controller once it has ended, and
        // would be passed over as older than the state now.
        if !self.inner.sender.has_late_block() {
            self.binding.send_values_to_controller(&self.inner.sender);
        }
    }

    /// [`ParamSender::loading`]. With a block that goes on, what earlier blocks gave is told
    /// the controller first: the load replaces it.
    pub(crate) fn loading_without_late_values(&mut self) -> WriteGuard {
        let loading = self.inner.sender.loading();
        if self.inner.sender.has_late_block() {
            self.binding.send_values_to_controller(&self.inner.sender);
        }
        loading
    }

    /// Follows a values change the plugin reported, if one is kept.
    fn apply_values_change(&mut self) {
        if std::mem::take(&mut self.inner.is_value_sync_pending) {
            if self.binding.separate_controller() {
                self.follow_controller();
            } else if self.binding.reports_values_late() && !self.inner.is_in_call {
                // The values that wait may have been set after what changed: they stay. What the
                // plugin changed itself and also reports as edits replaces them by those.
                for slot in 0..self.inner.sender.len() {
                    self.binding.forget_sent_value(slot);
                }
            } else {
                // The new values took effect at once (for CLAP, `params.h`): a value set before and not yet taken is
                // older. In a call, only one set before what made the call.
                if !self.inner.is_in_call {
                    self.inner.sender.new_epoch();
                }
                for slot in 0..self.inner.sender.len() {
                    let turn = self.said_turn(slot);
                    self.inner.sender.replace(slot, turn);
                }
            }
        }
    }

    /// Reads the edits, keeps their notices for the take and gives the processor the values it has
    /// not heard of.
    pub(crate) fn collect_edits(&mut self) {
        for slot in 0..self.inner.sender.len() {
            if self.inner.sender.is_given_newer_than_sent(slot) {
                self.binding.forget_sent_value(slot);
            }
        }
        let edits = self.binding.take_edits();
        self.keep_edits(edits);
    }

    /// The turn of what the plugin says now of the parameter in `slot`: an edit, or a value it
    /// changed by itself.
    fn said_turn(&self, slot: usize) -> u64 {
        let table = self.inner.sender.turn_table();
        match self.inner.heard {
            Some(load) if self.inner.is_loading => turn_table::in_load(load),
            // In a plugin server, during a call, which may be what made the plugin say it: after
            // all the server has heard and what the plugin had as the call began, and before what
            // the client asks for from then on.
            Some(heard) if self.inner.is_in_call => {
                let had = self.inner.had_at_call.get(slot).copied().unwrap_or(0);
                turn_table::in_call(heard.max(had))
            }
            _ => table.draw(),
        }
    }

    /// [`collect_edits`](Self::collect_edits) for what is read already.
    pub(crate) fn keep_edits(&mut self, edits: Edits) {
        for (id, value) in edits.values {
            if let Some(slot) = self.inner.sender.slot(id) {
                let turn = self.said_turn(slot);
                self.inner.sender.store_edit(slot, value, turn);
            }
        }
        for (id, value) in edits.taken {
            if let Some(slot) = self.inner.sender.slot(id) {
                let turn = self.said_turn(slot);
                self.inner.sender.sync_edit(slot, value, turn);
            }
        }
        self.inner.edits.extend(edits.notices);
        self.inner.notices.editor |= edits.editor;
    }

    /// Takes the values the plugin's controller reports after it changed them: each value still
    /// waiting for the processor is replaced, and the processor is told the others, which the
    /// plugin is not given.
    pub(crate) fn follow_controller(&mut self) {
        for slot in 0..self.inner.sender.len() {
            // A parameter the controller answers nothing for keeps the value it had.
            let Ok(reading) = self.binding.reading(slot) else {
                continue;
            };
            if reading.clamped {
                self.inner.values_clamped = self.inner.values_clamped.saturating_add(1);
            }
            if self.inner.sender.is_told(slot, reading.value) {
                continue;
            }
            let turn = self.said_turn(slot);
            if self.inner.sender.pending_in(slot).is_some() {
                self.inner.sender.store_at(slot, reading.value, turn);
            } else {
                self.inner.sender.sync(slot, reading.value, turn);
            }
        }
    }

    /// Returns how often something went wrong on the main thread so far.
    #[must_use]
    pub fn counts(&self) -> ControllerCounts {
        let mut counts = self.binding.counts();
        counts.values_clamped = self.inner.values_clamped;
        // Beside what the binding lost, what did not fit in the notices kept here.
        counts.notices_lost += self.inner.notices_lost + self.inner.notices.param_clears.losses();
        counts
    }
}
