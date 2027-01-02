//! The calls that are answered later, and what a slot says.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tutti_plugin_db::PluginId;
use tutti_plugin_types::{Error, ErrorKind, Notice, ParamId};
use tutti_rt_notify::Notifier;
use tutti_units::{Latency, Losses};

use crate::SavedSlot;

/// A number that no other slot and no other call of any slot has.
pub(crate) fn next_number() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Tells one call from another, of this slot or any other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CallId(pub(crate) u64);

/// Where a slot leaves the answer of one call.
pub(crate) type Place = Arc<Mutex<Option<Result<Answer, Error>>>>;

/// A call that has begun. Give it to [`PluginSlot::wait`](crate::PluginSlot::wait) or
/// [`PluginSlot::try_wait`](crate::PluginSlot::try_wait) for its answer.
#[must_use = "the call goes on without it, and its answer is then lost"]
pub struct Call<T, E = Error> {
    pub(crate) id: CallId,
    /// The number of the slot it is a call of.
    pub(crate) slot: u64,
    pub(crate) place: Place,
    pub(crate) take: fn(Result<Answer, Error>) -> Result<T, E>,
    /// Its answer was taken.
    pub(crate) is_answered: bool,
    /// A [`load`](crate::PluginSlot::load) is told that its call was dropped.
    pub(crate) on_drop: Option<OnDrop>,
}

/// Tells the slot, as it goes, that the call was dropped.
pub(crate) struct OnDrop {
    pub(crate) is_dropped: Arc<AtomicBool>,
    pub(crate) notifier: Notifier,
}

impl Drop for OnDrop {
    fn drop(&mut self) {
        self.is_dropped.store(true, Ordering::Release);
        self.notifier.notify();
    }
}

impl<T, E> Call<T, E> {
    /// What [`SlotEvent::Answered`] calls it.
    #[must_use]
    pub fn id(&self) -> CallId {
        self.id
    }

    /// The answer, if the slot has left it.
    pub(crate) fn answer(&mut self) -> Option<Result<T, E>> {
        let answer = self
            .place
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()?;
        self.is_answered = true;
        Some((self.take)(answer))
    }
}

impl<T, E> fmt::Debug for Call<T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Call").field("id", &self.id).finish()
    }
}

/// Whether a slot's plugin plays, and if not, why: [`PluginSlot::status`](crate::PluginSlot::status).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Status {
    /// An instance plays. Another can be on its way to take over from it. It does not say that
    /// your processor sounds: one made before the ports changed does not
    /// ([`Stale`](crate::Away::Stale)), and a block that the slot is busy
    /// for plays nothing.
    Playing,
    /// None plays, and one is on its way: from a [`load`](crate::PluginSlot::load), an install,
    /// or between two activations of the same one.
    Loading,
    /// There is none: none was installed, or it was [removed](crate::PluginSlot::remove).
    Empty,
    /// There is none: the one that was on its way did not come to play, for this reason. A load
    /// that fails while another plays is only that call's answer.
    Failed(Error),
    /// There is none: the one that played is gone though not replaced, as
    /// [`SlotEvent::Ended`] said.
    Ended(Error),
}

/// What a slot says, from [`PluginSlot::try_next_event`](crate::PluginSlot::try_next_event) or
/// [`PluginSlot::poll_next_event`](crate::PluginSlot::poll_next_event).
#[derive(Debug)]
#[non_exhaustive]
pub enum SlotEvent {
    /// A call was answered: [`PluginSlot::try_wait`](crate::PluginSlot::try_wait) has its answer.
    Answered {
        /// The call.
        call: CallId,
    },
    /// The plugin's own notice.
    ///
    /// When a plugin that plays is replaced, removed or gone, the slot ends the gestures and the
    /// group of edits that it had said had begun, ahead of [`Notice::EditorClosed`],
    /// [`Started`](Self::Started) and [`Ended`](Self::Ended). A restart keeps the plugin and ends
    /// nothing.
    Notice(Notice),
    /// The knobs have the values the plugin has now.
    ValuesRead,
    /// An instance has begun to play: the first, another, or the same one activated again.
    Started {
        /// The latency, if it is another than the last instance's.
        latency: Option<Latency>,
    },
    /// The ports or the layout are others. Take a new
    /// [`processor`](crate::PluginSlot::processor) for the audio thread: the old ones do
    /// nothing any more.
    NeedsNewProcessor,
    /// The knobs are others. Take new [`params`](crate::PluginSlot::params): the old ones do
    /// nothing any more.
    ParamsReplaced,
    /// The plugin does not take what you set.
    Refused(Setting, Error),
    /// A restart the plugin asked for failed, and it plays on as it was.
    Failed(Error),
    /// An instance is gone though you did not replace it: its server ended, or a restart lost
    /// it. Every instance that the slot gives up this way is told here. A server that ended is
    /// gone with its plugin: load the next one in a new server.
    ///
    /// The slot keeps what it knows of it, which the next
    /// [`install`](crate::PluginSlot::install) gives the new one. Install one if the slot has
    /// none coming: [`is_empty`](crate::PluginSlot::is_empty). Otherwise one plays or is on its
    /// way.
    Ended(Error),
    /// So many events did not fit and were dropped, because they were not taken: gestures and
    /// groups of edits, requests to clear a parameter, answers' events and ends. Take a gesture
    /// you saw begin as ended. An answer is still there for [`try_wait`](crate::PluginSlot::try_wait).
    ///
    /// Events that say the same are merged while you have not taken them, so this takes
    /// thousands of them.
    Lost(Losses),
}

/// What a call answered.
pub(crate) enum Answer {
    /// An install, a replace, a configure or a preset load is done.
    Done,
    /// A restore is done, with the values the plugin took none of.
    Restored(Vec<(ParamId, Error)>),
    /// A save is done.
    Saved(Box<SavedSlot>),
    /// A save failed.
    NotSaved(Box<SaveError>),
}

/// What an answer of another kind than its call's would be: the slot makes none.
const WRONG_ANSWER: &str = "a call is answered with what it asked for";

impl Answer {
    pub(crate) fn done(answer: Result<Answer, Error>) -> Result<(), Error> {
        answer.map(|answer| assert!(matches!(answer, Answer::Done), "{WRONG_ANSWER}"))
    }

    pub(crate) fn restored(answer: Result<Answer, Error>) -> Result<Vec<(ParamId, Error)>, Error> {
        answer.map(|answer| match answer {
            Answer::Restored(refused) => refused,
            _ => unreachable!("{WRONG_ANSWER}"),
        })
    }

    pub(crate) fn saved(answer: Result<Answer, Error>) -> Result<SavedSlot, SaveError> {
        match answer {
            Ok(Answer::Saved(saved)) => Ok(*saved),
            Ok(Answer::NotSaved(error)) => Err(*error),
            _ => unreachable!("{WRONG_ANSWER}"),
        }
    }
}

/// Why [`PluginSlot::save`](crate::PluginSlot::save) did not get the plugin's state, with what
/// the slot has all the same.
///
/// That is the knobs as they are, and the state of the last save or restore, so what the plugin
/// changed by itself since then is not in it. Write it over an older save only if that is what
/// you want.
#[derive(Debug)]
pub struct SaveError {
    error: Error,
    saved: Box<SavedSlot>,
}

impl SaveError {
    pub(crate) fn new(error: Error, saved: SavedSlot) -> SaveError {
        SaveError {
            error,
            saved: Box::new(saved),
        }
    }

    /// Why the plugin did not answer with its state.
    #[must_use]
    pub fn error(&self) -> &Error {
        &self.error
    }

    /// What the slot has.
    #[must_use]
    pub fn saved(&self) -> &SavedSlot {
        &self.saved
    }

    /// Takes what the slot has out of the error.
    #[must_use]
    pub fn into_saved(self) -> SavedSlot {
        *self.saved
    }
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("save: the plugin did not give its state")
    }
}

impl std::error::Error for SaveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// Why [`PluginSlot::install`](crate::PluginSlot::install) or
/// [`PluginSlot::replace`](crate::PluginSlot::replace) did not take a plugin. It has it.
pub enum InstallError<P> {
    /// Another move runs.
    Busy(P),
    /// The slot is another plugin's. [`PluginSlot::replace`](crate::PluginSlot::replace) takes
    /// one.
    OtherPlugin {
        /// The plugin you gave.
        plugin: P,
        /// The one the slot is for.
        expected: PluginId,
    },
}

impl<P> InstallError<P> {
    /// The plugin back.
    pub fn into_plugin(self) -> P {
        match self {
            InstallError::Busy(plugin) | InstallError::OtherPlugin { plugin, .. } => plugin,
        }
    }

    /// [`Busy`](ErrorKind::Busy) or [`InvalidInput`](ErrorKind::InvalidInput).
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            InstallError::Busy(_) => ErrorKind::Busy,
            InstallError::OtherPlugin { .. } => ErrorKind::InvalidInput,
        }
    }
}

impl<P> fmt::Debug for InstallError<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InstallError::Busy(_) => f.debug_tuple("Busy").finish_non_exhaustive(),
            InstallError::OtherPlugin { expected, .. } => f
                .debug_struct("OtherPlugin")
                .field("expected", expected)
                .finish_non_exhaustive(),
        }
    }
}

impl<P> fmt::Display for InstallError<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InstallError::Busy(_) => f.write_str("install: another move runs"),
            InstallError::OtherPlugin { expected, .. } => {
                write!(f, "install: the slot is for the plugin {expected}")
            }
        }
    }
}

impl<P> std::error::Error for InstallError<P> {}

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
