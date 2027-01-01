use std::mem;

use bitflags::bitflags;
use tutti_param::ParamId;
use tutti_units::{Losses, Normalized, Tail};

use crate::{ControlPageId, EditorSize, MenuRequest, PresetLocation};

bitflags! {
    /// Why a plugin asks to be restarted. It can be empty, if the plugin gives no reason.
    ///
    /// With the `serde` feature, the flags are saved as their names joined by ` | ` in a text
    /// format, and as a `u8` in a binary one.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    pub struct RestartReasons: u8 {
        /// Close the plugin and load it again. Deactivating and activating it is not enough. A VST
        /// 3 plugin asks for this, and an Audio Unit whose process ended.
        const RELOAD = 1 << 0;
        /// The ports changed. Deactivate the plugin, read its ports again, make a new setup and
        /// activate it.
        const PORTS = 1 << 1;
        /// The latency changed. Deactivate and activate the plugin to get the new one.
        const LATENCY = 1 << 2;
    }
}

/// What your user did to a parameter in the plugin's window.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum EditKind {
    /// Took hold of a knob. Start recording automation.
    Begin,
    /// Moved it to this value. This can also come without a [`Begin`](Self::Begin).
    Value(Normalized),
    /// Let go of it. Stop recording automation.
    End,
}

// A `Normalized` is never NaN, so equality is reflexive.
impl Eq for EditKind {}

/// Something a plugin tells your app. You get these from `Controller::take_notices` and
/// `Plugin::take_notices` for a plugin in your own process, and as reports of one in a server.
///
/// If a plugin says the same thing several times before you take the notices, you get one notice
/// with the latest value. The exceptions are the edits ([`Edit`](Self::Edit),
/// [`EditGroupBegin`](Self::EditGroupBegin) and [`EditGroupEnd`](Self::EditGroupEnd)), which are a
/// sequence whose order matters.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{Notice, RestartReasons};
///
/// /// Whether the plugin has to be closed and loaded again.
/// fn needs_reload(notices: &[Notice]) -> bool {
///     notices.iter().any(|notice| {
///         matches!(notice, Notice::Restart(reasons) if reasons.contains(RestartReasons::RELOAD))
///     })
/// }
/// assert!(!needs_reload(&[Notice::StateDirty]));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Notice {
    /// The plugin asks for a restart. Deactivate and activate it. If the reasons contain
    /// [`RestartReasons::RELOAD`], close it and load it again instead.
    Restart(RestartReasons),
    /// The plugin changed its parameters.
    ParamsChanged {
        /// Values changed, for example because a preset was loaded. Read the values you show again.
        values: bool,
        /// Anything else about the parameters changed, such as names or the list itself. Read the
        /// list again, and the values.
        info: bool,
    },
    /// The CLAP plugin asks you to remove what you keep for one of its parameters: its automation,
    /// its modulation, or both. A plugin asks this when a parameter no longer means what it did.
    ///
    /// The parameter can be one the plugin no longer has: a plugin asks this about a parameter it
    /// has removed, so look the id up in what you keep and not in the plugin's parameters.
    ///
    /// Of several about one parameter before you take the notices, you get one, with everything
    /// they asked for. Before you take them, requests are kept for [`Notices::MAX_PARAM_CLEARS`]
    /// parameters; one about a further parameter is lost, and counted in
    /// [`ControllerCounts::notices_lost`](crate::ControllerCounts::notices_lost).
    ///
    /// VST 3 has no such request. CLAP: `params.clear`.
    ParamClearRequested {
        /// The parameter.
        id: ParamId,
        /// Remove the parameter's automation.
        automation: bool,
        /// Remove the parameter's modulation.
        modulation: bool,
    },
    /// Ports have new names. If more than the names changed, you also get a
    /// [`Restart`](Self::Restart).
    PortsRenamed,
    /// The plugin's names for its notes changed. Read them again with `note_names`.
    NoteNamesChanged,
    /// The plugin's programs changed. Read them again with `programs`.
    ProgramsChanged,
    /// The CLAP plugin's pages for a hardware controller changed. Read them again with
    /// `control_pages`.
    ControlPagesChanged,
    /// The CLAP plugin suggests showing this page on the hardware controller, because your user is
    /// editing its parameters in the plugin's window. The id is one of `control_pages`.
    ///
    /// Of several before you take the notices, you get the last one.
    ControlPageSuggested(ControlPageId),
    /// The CLAP plugin loaded a preset: one you asked for with `load_preset`, or one your user
    /// chose in the plugin's window. Show it as the current one, and read the values you show
    /// again.
    ///
    /// Of several before you take the notices, you get the last one.
    PresetLoaded {
        /// Where the preset is.
        location: PresetLocation,
        /// Which preset of the location it is, for one that holds several.
        key: Option<String>,
    },
    /// The CLAP plugin could not load a preset. Some values may have changed all the same, so read
    /// the values you show again.
    ///
    /// Of several before you take the notices, you get the last one.
    PresetFailed {
        /// Where the preset is.
        location: PresetLocation,
        /// Which preset of the location it is, for one that holds several.
        key: Option<String>,
        /// The operating system's error code, if there is one.
        os_error: Option<i32>,
        /// What the plugin says went wrong, if it says anything.
        message: Option<String>,
    },
    /// The plugin asks you to show a context menu. See [`MenuRequest`].
    ///
    /// Of several before you take the notices, you get the last one.
    MenuRequested(MenuRequest),
    /// The plugin's tail is now this long. `Controller::activation` still returns the old one.
    TailChanged(Tail),
    /// The plugin's state changed since it was last saved. Mark the project as modified.
    StateDirty,
    /// The plugin wants to process audio. If your app stopped sending it blocks, start again.
    ProcessRequested,
    /// The CLAP plugin has parameter values to report. If your app is not sending it blocks, call
    /// `Processor::flush`.
    FlushRequested,
    /// The plugin wants its window to be opened.
    EditorRequested,
    /// The plugin wants its window to have this size. Resize your window, then call
    /// `Editor::set_size`.
    ///
    /// A CLAP or VST 3 plugin in your own process sends this only when it asks on another thread
    /// than the main one; when it asks on the main thread, the function you gave to
    /// `Editor::open_in` is called instead. An Audio Unit and a plugin in a server always send
    /// this.
    EditorResize(EditorSize),
    /// The plugin's window was closed. If `Editor::is_open` still returns `true`, call
    /// `Editor::close`.
    EditorClosed,
    /// The plugin added or removed a timer or a file descriptor. You can ignore this if your main
    /// loop reads the `RunLoop` again before each wait.
    RunLoopChanged,
    /// Your user changed a parameter in the plugin's window.
    Edit {
        /// The parameter.
        id: ParamId,
        /// What your user did.
        kind: EditKind,
    },
    /// The edits from here to [`EditGroupEnd`](Self::EditGroupEnd) belong together. Make them one
    /// undo step.
    EditGroupBegin,
    /// Ends a group of edits.
    EditGroupEnd,
    /// The VST 3 plugin rejected a value you set, after `Controller::set` had already returned.
    /// A plugin in a server reports this for any value. In your own process `set` fails instead,
    /// and this is reported for a value of `set_all`. It is also reported, for any format, for a
    /// value kept while the plugin was inactive that the activation could not give it. The plugin
    /// keeps the value it had, and the refused one is never heard.
    SetRefused {
        /// The parameter.
        id: ParamId,
    },
}

impl Notice {
    /// Returns what is left of a notice when the plugin is activated, or `None` if nothing is. A
    /// host uses this.
    ///
    /// An activation reads the ports, parameters, latency and tail again, so notices about those
    /// are done. Of a restart, only the request to reload is left.
    #[must_use]
    pub fn before_activation(&self) -> Option<Notice> {
        match self {
            Notice::Restart(why) => why
                .contains(RestartReasons::RELOAD)
                .then_some(Notice::Restart(RestartReasons::RELOAD)),
            Notice::ParamsChanged { .. } | Notice::PortsRenamed | Notice::TailChanged(_) => None,
            other => Some(other.clone()),
        }
    }
}

/// Notices not yet taken, merged as one take gives them.
///
/// A notice said several times is there once, with what each time said of it. The edits are kept in
/// the order they happened, a refused value is there once per parameter, and so is a request to
/// clear one, for at most [`MAX_PARAM_CLEARS`](Self::MAX_PARAM_CLEARS) parameters.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::{Notice, Notices};
///
/// let mut notices = Notices::default();
/// notices.push(Notice::StateDirty);
/// notices.push(Notice::PortsRenamed);
/// notices.push(Notice::StateDirty);
/// assert_eq!(notices.len(), 2);
/// for notice in &notices {
///     println!("{notice:?}");
/// }
/// assert_eq!(notices.into_vec(), [Notice::PortsRenamed, Notice::StateDirty]);
/// ```
#[derive(Debug, Clone, Default)]
pub struct Notices {
    notices: Vec<Notice>,
    /// How many of them are [`Notice::ParamClearRequested`].
    param_clears: usize,
    lost: Losses,
}

impl Notices {
    /// The most parameters a [`Notice::ParamClearRequested`] is kept for, since a plugin can name
    /// any number.
    pub const MAX_PARAM_CLEARS: usize = 256;

    /// Returns how many notices did not fit and were dropped.
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.lost
    }

    /// Counts notices that were lost before they reached these.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_types::Notices;
    /// use tutti_units::Losses;
    ///
    /// let mut notices = Notices::default();
    /// notices.add_lost(Losses::lost(2));
    /// assert_eq!(notices.losses(), Losses::lost(2));
    /// assert!(notices.is_empty());
    /// ```
    pub fn add_lost(&mut self, losses: Losses) {
        self.lost += losses;
    }

    /// Adds `notice`, merged with what is there.
    ///
    /// See [`Notices`] for an example.
    pub fn push(&mut self, notice: Notice) {
        let in_order = matches!(
            notice,
            Notice::Edit { .. } | Notice::EditGroupBegin | Notice::EditGroupEnd
        );
        let same = self.notices.iter_mut().find(|w| match (&**w, &notice) {
            (Notice::SetRefused { id }, Notice::SetRefused { id: other }) => id == other,
            (
                Notice::ParamClearRequested { id, .. },
                Notice::ParamClearRequested { id: other, .. },
            ) => id == other,
            (w, notice) => !in_order && mem::discriminant(w) == mem::discriminant(notice),
        });
        match (same, notice) {
            (None, notice @ Notice::ParamClearRequested { .. }) => {
                if self.param_clears == Self::MAX_PARAM_CLEARS {
                    self.lost += Losses::lost(1);
                } else {
                    self.param_clears += 1;
                    self.notices.push(notice);
                }
            }
            (None, notice) => self.notices.push(notice),
            (Some(Notice::Restart(why)), Notice::Restart(more)) => *why |= more,
            (
                Some(Notice::ParamsChanged { values, info }),
                Notice::ParamsChanged {
                    values: more_values,
                    info: more_info,
                },
            ) => {
                *values |= more_values;
                *info |= more_info;
            }
            (
                Some(Notice::ParamClearRequested {
                    automation,
                    modulation,
                    ..
                }),
                Notice::ParamClearRequested {
                    automation: more_automation,
                    modulation: more_modulation,
                    ..
                },
            ) => {
                *automation |= more_automation;
                *modulation |= more_modulation;
            }
            (Some(old), notice) => *old = notice,
        }
    }

    /// Returns how many notices there are, after those that say the same were merged.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_types::{Notice, Notices};
    ///
    /// let notices: Notices = [Notice::StateDirty, Notice::StateDirty].into_iter().collect();
    /// assert_eq!(notices.len(), 1);
    /// ```
    #[must_use]
    pub fn len(&self) -> usize {
        self.notices.len()
    }

    /// Returns whether there is no notice. Notices that were [lost](Self::losses) are not counted.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_plugin_types::Notices;
    ///
    /// assert!(Notices::default().is_empty());
    /// ```
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.notices.is_empty()
    }

    /// Returns the notices in the order they were first said.
    pub fn iter(&self) -> std::slice::Iter<'_, Notice> {
        self.notices.iter()
    }

    /// Returns the notices as a take gives them: those about the plugin in the order of
    /// [`Notice`]'s variants, then what its user did and what was refused, in the order it
    /// happened.
    ///
    /// See [`Notices`] for an example.
    #[must_use]
    pub fn into_vec(mut self) -> Vec<Notice> {
        // Stable.
        self.notices.sort_by_key(place);
        self.notices
    }
}

impl Extend<Notice> for Notices {
    fn extend<I: IntoIterator<Item = Notice>>(&mut self, notices: I) {
        for notice in notices {
            self.push(notice);
        }
    }
}

impl FromIterator<Notice> for Notices {
    fn from_iter<I: IntoIterator<Item = Notice>>(notices: I) -> Notices {
        let mut all = Notices::default();
        all.extend(notices);
        all
    }
}

/// The notices in the order they were first said.
impl IntoIterator for Notices {
    type Item = Notice;
    type IntoIter = std::vec::IntoIter<Notice>;

    fn into_iter(self) -> Self::IntoIter {
        self.notices.into_iter()
    }
}

/// The notices in the order they were first said.
impl<'a> IntoIterator for &'a Notices {
    type Item = &'a Notice;
    type IntoIter = std::slice::Iter<'a, Notice>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Where a take puts `notice`.
fn place(notice: &Notice) -> u8 {
    match notice {
        Notice::Restart(_) => 0,
        Notice::ParamsChanged { .. } => 1,
        Notice::ParamClearRequested { .. } => 2,
        Notice::PortsRenamed => 3,
        Notice::NoteNamesChanged => 4,
        Notice::ProgramsChanged => 5,
        Notice::ControlPagesChanged => 6,
        Notice::ControlPageSuggested(_) => 7,
        Notice::PresetLoaded { .. } => 8,
        Notice::PresetFailed { .. } => 9,
        Notice::MenuRequested(_) => 10,
        Notice::TailChanged(_) => 11,
        Notice::StateDirty => 12,
        Notice::ProcessRequested => 13,
        Notice::FlushRequested => 14,
        Notice::EditorRequested => 15,
        Notice::EditorResize(_) => 16,
        Notice::EditorClosed => 17,
        Notice::RunLoopChanged => 18,
        Notice::Edit { .. }
        | Notice::EditGroupBegin
        | Notice::EditGroupEnd
        | Notice::SetRefused { .. } => 19,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_value_of_each_parameter_is_reported_once() {
        let refused = |id| Notice::SetRefused {
            id: ParamId::new(id),
        };
        let notices: Notices = [1, 2, 1].map(refused).into_iter().collect();
        assert_eq!(notices.into_vec(), [refused(1), refused(2)]);
    }

    #[test]
    fn requests_to_clear_a_parameter_add_up_per_parameter() {
        let clear = |id, automation, modulation| Notice::ParamClearRequested {
            id: ParamId::new(id),
            automation,
            modulation,
        };
        let notices: Notices = [
            clear(1, true, false),
            clear(2, false, true),
            clear(1, false, true),
            clear(1, true, false),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            notices.into_vec(),
            [clear(1, true, true), clear(2, false, true)]
        );
    }

    #[test]
    fn requests_to_clear_are_kept_for_so_many_parameters_and_the_rest_counted() {
        let clear = |id| Notice::ParamClearRequested {
            id: ParamId::new(id),
            automation: true,
            modulation: false,
        };
        let kept = u32::try_from(Notices::MAX_PARAM_CLEARS).expect("a count");
        let mut notices: Notices = (0..kept + 3).map(clear).collect();
        // One already kept is merged, and is no loss; other notices still fit.
        notices.push(clear(0));
        notices.push(Notice::StateDirty);
        assert_eq!(notices.losses(), Losses::lost(3));
        let taken = notices.into_vec();
        assert_eq!(taken.len(), Notices::MAX_PARAM_CLEARS + 1);
        assert!(!taken.contains(&clear(kept)));
    }

    /// A plugin that reports without end leaves one notice of each.
    #[test]
    fn of_several_presets_loaded_the_last_is_kept() {
        let loaded = |key: u32| Notice::PresetLoaded {
            location: PresetLocation::Plugin,
            key: Some(key.to_string()),
        };
        let notices: Notices = (0..1000).map(loaded).collect();
        assert_eq!(notices.into_vec(), [loaded(999)]);
    }

    #[test]
    fn two_restarts_become_one_with_the_reasons_of_both() {
        let reasons = [RestartReasons::PORTS, RestartReasons::LATENCY];
        let notices: Notices = reasons.map(Notice::Restart).into_iter().collect();
        let both = RestartReasons::PORTS | RestartReasons::LATENCY;
        assert_eq!(notices.into_vec(), [Notice::Restart(both)]);
    }
}
