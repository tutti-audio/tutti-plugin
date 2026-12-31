//! The calls that are answered later, and what a slot says.

use std::fmt;

use tutti_plugin_types::{Error, Notice, ParamId};

use crate::SavedSlot;

/// Tells one call of a slot from another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CallId(pub(crate) u64);

/// A call that has begun. Give it to [`PluginSlot::wait`](crate::PluginSlot::wait) for its answer,
/// or let the answer come as [`SlotEvent::Answered`].
#[must_use = "the call goes on without it, and only an event then tells how it ended"]
pub struct Call<T> {
    pub(crate) id: CallId,
    pub(crate) take: fn(Answer) -> Option<T>,
}

impl<T> Call<T> {
    /// What [`SlotEvent::Answered`] calls it.
    #[must_use]
    pub fn id(&self) -> CallId {
        self.id
    }
}

impl<T> fmt::Debug for Call<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Call").field("id", &self.id).finish()
    }
}

/// What a slot says, from [`PluginSlot::try_next_event`](crate::PluginSlot::try_next_event) or
/// [`PluginSlot::poll_next_event`](crate::PluginSlot::poll_next_event).
#[derive(Debug)]
#[non_exhaustive]
pub enum SlotEvent {
    /// A call was answered.
    Answered {
        /// The call.
        call: CallId,
        /// How it went.
        answer: Result<Answer, Error>,
    },
    /// The plugin's own notice.
    Notice(Notice),
    /// The knobs have the values the plugin has now.
    ValuesRead,
    /// An instance plays: the first, another, or the same one activated again.
    Restarted,
    /// The ports or the parameters are others. Take a new
    /// [`processor`](crate::PluginSlot::processor) and new
    /// [`params`](crate::PluginSlot::params): the old ones do nothing any more.
    NeedsNewProcessor,
    /// The plugin does not take what you set.
    Refused(Setting, Error),
    /// A restart the plugin asked for left no instance.
    Failed(Error),
    /// The instance is gone, its server with it. The slot keeps what it knows of it, which the
    /// next [`install`](crate::PluginSlot::install) gives the new one.
    Ended(Error),
}

/// What a call answered.
#[derive(Debug)]
#[non_exhaustive]
pub enum Answer {
    /// An install, a configure or a preset load is done.
    Done,
    /// A restore is done, with the values the plugin took none of.
    Restored(Vec<(ParamId, Error)>),
    /// A save is done.
    Saved(Box<SavedSlot>),
}

impl Answer {
    pub(crate) fn done(self) -> Option<()> {
        matches!(self, Answer::Done).then_some(())
    }

    pub(crate) fn restored(self) -> Option<Vec<(ParamId, Error)>> {
        match self {
            Answer::Restored(refused) => Some(refused),
            _ => None,
        }
    }

    pub(crate) fn saved(self) -> Option<SavedSlot> {
        match self {
            Answer::Saved(saved) => Some(*saved),
            _ => None,
        }
    }
}

/// What a [`SlotEvent::Refused`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Setting {
    /// The value of a knob.
    Param(ParamId),
    /// [`PluginSlot::set_bypass`](crate::PluginSlot::set_bypass).
    Bypass,
    /// [`PluginSlot::set_track`](crate::PluginSlot::set_track).
    Track,
}
