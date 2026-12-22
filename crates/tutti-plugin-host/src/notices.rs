//! What a plugin told its host: the take of an active plugin, and the counts of its main side.
//!
//! A format answers a take as [`Levels`], the same flags for both; the layer merges takes and turns them into
//! [`Notice`]s. The layer keeps nothing but the levels an activation took and could not satisfy.

use tutti_plugin_types::{EditorSize, Notice, RestartReasons};
use tutti_units::{Losses, Tail};

use crate::{Controller, Plugin};

/// The notices raised and not yet returned, as levels.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Levels {
    /// A restart was asked for, whether or not [`reasons`](Self::reasons) says why.
    pub(crate) restart: bool,
    pub(crate) reasons: RestartReasons,
    pub(crate) ports_renamed: bool,
    pub(crate) values: bool,
    pub(crate) info: bool,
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
    /// CLAP `request_callback`: a main-thread call is owed. It is no notice, and the binding says it at every take until
    /// the call is made, so it is not kept.
    pub(crate) callback: bool,
}

impl Levels {
    pub(crate) fn merge(&mut self, other: Levels) {
        self.restart |= other.restart;
        self.reasons |= other.reasons;
        self.ports_renamed |= other.ports_renamed;
        self.values |= other.values;
        self.info |= other.info;
        self.tail |= other.tail;
        self.state_dirty |= other.state_dirty;
        self.process |= other.process;
        self.flush |= other.flush;
        self.editor |= other.editor;
        self.editor_resize = other.editor_resize.or(self.editor_resize);
        self.editor_closed |= other.editor_closed;
        self.run_loop |= other.run_loop;
    }

    /// What is left of notices raised before an activation read the plugin: a reload, which no activation does, and
    /// what an activation reads nothing of.
    pub(crate) fn before_activation(self) -> Levels {
        Levels {
            reasons: self.reasons & RestartReasons::RELOAD,
            state_dirty: self.state_dirty,
            process: self.process,
            flush: self.flush,
            editor: self.editor,
            editor_resize: self.editor_resize,
            editor_closed: self.editor_closed,
            run_loop: self.run_loop,
            ..Levels::default()
        }
    }

    /// What is left of notices raised while the plugin was activated, before its latency and tail were read. The
    /// ports and parameters were read earlier, so what was said of them stays.
    pub(crate) fn during_activation(self) -> Levels {
        Levels {
            reasons: self.reasons - RestartReasons::LATENCY,
            tail: false,
            ..self
        }
    }

    /// The notices, in the order of [`Notice`]'s variants. `tail` is the tail to tell, when it changed.
    pub(crate) fn notices(self, tail: Option<Tail>) -> Vec<Notice> {
        let restart = self.restart || !self.reasons.is_empty();
        [
            restart.then_some(Notice::Restart(self.reasons)),
            (self.values || self.info).then_some(Notice::ParamsChanged {
                values: self.values,
                info: self.info,
            }),
            self.ports_renamed.then_some(Notice::PortsRenamed),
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
        .collect()
    }
}

/// The counts of a [`Controller`], from [`Controller::counts`]: what happened on the main side, cumulative and never
/// reset on read. The audio side's are [`ProcessorCounts`](crate::ProcessorCounts); nothing is counted in both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ControllerCounts {
    /// Host callbacks refused for the thread the plugin made them on, since it was loaded. The plugin has a bug, and
    /// what it asked did not happen.
    pub wrong_thread_calls: u64,
    /// Panics caught on the main side and stopped, since the plugin was loaded: of the host's wake, say.
    pub panics: u64,
    /// Host callbacks refused because they were re-entrant or what they needed was in use, since the plugin was
    /// loaded. The plugin got a refusal it may not handle.
    pub busy_calls: u64,
    /// Commands the plugin made that the binding's queue did not take, since it was loaded: the app does not read
    /// them often enough, or the plugin floods it.
    pub notices_lost: Losses,
    /// Values the plugin reported outside a parameter's range and that were brought into it, over this activation.
    /// The plugin has a bug, and [`Controller::value`] is not what it said.
    pub values_clamped: u64,
}

impl Plugin {
    /// Takes what the plugin raised so far, as levels.
    pub(crate) fn take_levels(&mut self) -> Levels {
        match self {
            #[cfg(feature = "clap")]
            Plugin::Clap(plugin) => crate::clap::take_levels(plugin),
            #[cfg(feature = "vst3")]
            Plugin::Vst3(plugin) => crate::vst3::levels(plugin.take_notices()),
        }
    }

    /// What the inactive plugin told the host since the last take, as [`Controller::take_notices`] returns it of an
    /// active one and in the same order. A CLAP plugin's `request_callback` is answered here too.
    ///
    /// Take after a load, a [`restore`](Self::restore), a [`RunLoop`](crate::RunLoop)'s calls and a deactivation, and
    /// when the host's wake runs. What is not taken is not lost: an activation satisfies it, or the first take of the
    /// [`Controller`] returns it.
    ///
    /// - [`Notice::Restart`] says what to read again ([`ports`](Self::ports)); the next activation is the restart.
    /// - [`Notice::TailChanged`] is not returned: an activation reads the tail.
    /// - The value of a [`Notice::Edit`] is the app's to keep, as [`Deactivated::unapplied`](crate::Deactivated::unapplied)
    ///   is: there is no processor to give it to. The app [sets](Controller::set) it after the activation, and puts it in
    ///   [`State::unapplied`](tutti_plugin_types::State::unapplied) of a state it saves before.
    #[must_use = "a take consumes the plugin's edits and restart requests: dropping it loses them"]
    pub fn take_notices(&mut self) -> Vec<Notice> {
        let mut levels = self.take_levels();
        #[cfg(feature = "clap")]
        if levels.callback
            && let Plugin::Clap(plugin) = self
        {
            plugin.on_main_thread();
            levels.merge(self.take_levels());
        }
        let edits = match self {
            #[cfg(feature = "clap")]
            Plugin::Clap(_) => crate::edits::Edits::default(),
            #[cfg(feature = "vst3")]
            Plugin::Vst3(plugin) => crate::vst3::take_edits(plugin),
        };
        levels.editor |= edits.editor;
        let mut notices = levels.notices(None);
        notices.extend(edits.notices);
        notices
    }
}

impl Controller {
    /// What the plugin told the host since the last take, and does what the layer owes for it.
    ///
    /// Take after every call into the plugin on the main thread (a [`RunLoop`](crate::RunLoop)'s among them), after
    /// blocks and flushes, and when the host's wake
    /// runs ([`Host::with_wake`](crate::Host::with_wake)), and once after
    /// [`Plugin::activate`](crate::Plugin::activate). A CLAP plugin's notice raised on the main thread runs no wake,
    /// and a VST 3 plugin raises nothing when its tail changes, so taking only on a wake misses both. The take never
    /// waits.
    ///
    /// First the levels, each there once however often it was raised, in this order: [`Notice::Restart`],
    /// [`Notice::ParamsChanged`], [`Notice::PortsRenamed`], [`Notice::TailChanged`], [`Notice::StateDirty`],
    /// [`Notice::ProcessRequested`], [`Notice::FlushRequested`], [`Notice::EditorRequested`], [`Notice::EditorResize`],
    /// [`Notice::EditorClosed`], [`Notice::RunLoopChanged`]. Then what the plugin's
    /// user did in the plugin's own window: [`Notice::Edit`], [`Notice::EditGroupBegin`] and [`Notice::EditGroupEnd`].
    /// Nothing is in an empty list.
    ///
    /// The app begins an automation touch at [`EditKind::Begin`](tutti_plugin_types::EditKind::Begin), records each
    /// [`Value`](tutti_plugin_types::EditKind::Value) and ends the touch at
    /// [`End`](tutti_plugin_types::EditKind::End); it makes one undo step of what stands between a group's ends. A
    /// `Value` may stand with no `Begin`. The layer drops and arbitrates nothing: a value set or pushed during a gesture
    /// is delivered ([`Processor::in_gesture`](crate::Processor::in_gesture) says one is open).
    ///
    /// - CLAP: an edit is a gesture event a block's output holds, and a value the plugin writes between a parameter's
    ///   two; it is not in [`Output::params`](crate::Output::params), where a value outside a gesture stays. An edit
    ///   arrives in the output of a block or a flush and runs no wake, so the app also takes after those. The edits
    ///   of one parameter between two takes are one record: several gestures are one `Begin`, the latest `Value` and
    ///   `End`, and one that ended while another is open, when the app has the `Begin` of the first, is `End`,
    ///   `Begin`. The parameters are in id order, not in the order they were edited. An edit of a parameter the plugin
    ///   did not declare at activation is counted in [`Output::lost`](crate::Output::lost). A gesture still open at a
    ///   [`reset`](crate::Processor::reset) stays open, as CLAP's reset clears the processing state and says nothing of
    ///   gestures; one still open at [`deactivate`](Self::deactivate) ends with the activation and no `End` is raised.
    /// - VST 3: an edit is `beginEdit`, `performEdit` or `endEdit`, in the order the plugin called them, the latest value
    ///   of a gesture standing before its `End`; a value with no place among them stands at the end, inside a group that
    ///   ends the list. Each edited value of a parameter declared at activation, a hidden or read-only one among them,
    ///   is also given to the plugin's processor as [`set`](Self::set) values are, and is
    ///   [`unapplied`](Self::unapplied) until it has been. An edit of another id is returned and goes no further.
    ///
    /// What the layer does of its own in this call:
    ///
    /// - CLAP `request_show`, from any thread, is [`Notice::EditorRequested`]; `request_hide` on the main thread is
    ///   answered no, as the app's window is the app's to hide. A resize asked off the main thread is
    ///   [`Notice::EditorResize`], in both formats.
    /// - CLAP `closed` saying the editor was destroyed: the editor is destroyed as `gui.h` asks, so it is not open.
    /// - CLAP `request_callback`: `on_main_thread` runs, once, and what it raises is in this take. A plugin that asks
    ///   for another call from inside it gets it at the next take, for which no wake runs.
    /// - A VST 3 values change: each value [`set`](Self::set) still wants ([`unapplied`](Self::unapplied)) becomes
    ///   the edit controller's current value, which may be another than the one set, since the controller heard every
    ///   `set` at the call. The processor is told the others too, without giving them to the plugin, so that the point
    ///   before the next change carries the controller's value. A CLAP plugin's waiting values stay as they are.
    /// - VST 3 values of the blocks and flushes since the last take: the last value of each parameter one gave the
    ///   plugin (a set or pushed one, or a mapped MIDI message) or the plugin wrote is told to the edit controller
    ///   (`setParamNormalized`), one call per parameter, which raises no [`Notice::Edit`]. A value of the host's for a
    ///   parameter that is neither automatable, read-only nor hidden is between `beginEditFromHost` and
    ///   `endEditFromHost`. One older than what the app or the plugin's user set since is not told, nor one of a block
    ///   before a values change or a [`restore`](Self::restore). A [`set`](Self::set) value is told again when its
    ///   block has run.
    /// - A VST 3 MIDI mapping that changed (`kMidiCCAssignmentChanged`): it is read again, and the next message pushed
    ///   goes by it. The parameters are to be listed again too, so [`Notice::ParamsChanged`] says so.
    /// - A VST 3 tail: it has no notice, so it is read at each take and compared with the last.
    ///
    /// An activation reads the ports, parameters, latency and tail, so what was raised of them before it is not in the
    /// first take, and neither is what was raised of the latency and tail while it ran. A reload, a changed state,
    /// a request to be processed, for a flush or for the editor, what is said of the editor, a changed run loop, and
    /// every edit are. The notices not yet taken when the plugin is deactivated are in
    /// [`Deactivated::notices`](crate::Deactivated::notices), and an inactive plugin's are
    /// [`Plugin::take_notices`]'s.
    ///
    /// The take reads every notice the binding holds, and drops the ones the layer does not return: VST 3's note
    /// expression, key switch, routing and unit changes. It reads the VST 3 binding's
    /// commands and edits too, so an app that takes notices does not read them through `as_vst3`; CLAP's commands are
    /// not taken and stay readable through `as_clap`.
    #[must_use = "a take consumes the plugin's edits and restart requests: dropping it loses them"]
    pub fn take_notices(&mut self) -> Vec<Notice> {
        // Asked again from inside the call: owed to the next take, so this one ends.
        if self.keep_levels().callback {
            self.binding.on_main_thread();
        }
        self.catch_up();
        let levels = std::mem::take(&mut self.parts.kept);
        let tail = levels.tail.then(|| self.binding.tail());
        let mut notices = levels.notices(tail);
        notices.append(&mut self.parts.edits);
        notices
    }

    /// Takes what the plugin raised and keeps it for the take. Returns what was raised.
    fn keep_levels(&mut self) -> Levels {
        let raised = self.binding.take_levels();
        #[cfg(feature = "vst3")]
        {
            self.parts.values_to_follow |= raised.values;
        }
        self.parts.kept.merge(raised);
        raised
    }

    /// Reads what the plugin told so far, and keeps its notices for the take. A VST 3 edit controller that is an object
    /// of its own is brought up to date: a values change it raised is followed, and the values of the last blocks are
    /// told to it.
    pub(crate) fn catch_up(&mut self) {
        self.keep_levels();
        // Before the values are followed: a value the controller has changed since an edit replaces the edit's.
        self.collect_edits();
        #[cfg(feature = "vst3")]
        if std::mem::take(&mut self.parts.values_to_follow) && self.binding.value_follows_set() {
            self.follow_controller();
        }
        // After the edits and a values change, so that what they brought is not overwritten.
        self.binding.tell_values(&self.parts.wanted);
    }

    /// Reads the edits, keeps their notices for the take and gives the processor the values it has not heard of.
    pub(crate) fn collect_edits(&mut self) {
        let edits = self.binding.take_edits();
        for (id, value) in edits.values {
            if let Some(slot) = self.parts.wanted.slot(id) {
                self.parts.wanted.store(slot, value);
            }
        }
        self.parts.edits.extend(edits.notices);
        self.parts.kept.editor |= edits.editor;
    }

    /// Takes the values the plugin's controller reports after it changed them: each value still waiting for the
    /// processor is replaced, and the processor is told the others, which the plugin is not given.
    #[cfg(feature = "vst3")]
    pub(crate) fn follow_controller(&mut self) {
        for slot in 0..self.parts.wanted.len() {
            // A parameter the controller answers nothing for keeps the value it had.
            let Ok(reading) = self.binding.reading(slot) else {
                continue;
            };
            if reading.clamped {
                self.parts.values_clamped = self.parts.values_clamped.saturating_add(1);
            }
            if self.parts.wanted.unapplied_in(slot).is_some() {
                self.parts.wanted.store(slot, reading.value);
            } else {
                self.parts.wanted.know(slot, reading.value);
            }
        }
    }

    /// The counts of the plugin's main side.
    #[must_use]
    pub fn counts(&self) -> ControllerCounts {
        ControllerCounts {
            values_clamped: self.parts.values_clamped,
            ..self.binding.counts()
        }
    }
}
