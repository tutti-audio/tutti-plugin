use tutti_units::Unit;

/// An id your app gives to a note, so that later events can refer to that note alone. It is not
/// negative.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::NoteId;
///
/// let id = NoteId::new(5).unwrap();
/// assert_eq!(id.get(), 5);
/// assert_eq!(NoteId::new(-1), None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Unit)]
#[unit(range(min = 0, max = 2147483647))]
#[unit(Serde(feature = "serde"))]
pub struct NoteId(i32);

/// An id a plugin gives to a note that it sends to your app.
///
/// It can be the [`NoteId`] of one of your notes, or an id the plugin made up, which may be
/// negative. It is never -1, which means that there is no id.
///
/// # Examples
///
/// Finding out whether a plugin names one of your notes:
///
/// ```
/// use tutti_plugin_types::{NoteId, OutNoteId};
///
/// let mine = NoteId::new(5).unwrap();
/// let theirs = OutNoteId::new(5);
/// assert_eq!(theirs, Some(mine.into()));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Unit)]
#[unit(range(what = "an i32 other than -1", valid = |raw| raw != -1))]
#[unit(Serde(feature = "serde"))]
pub struct OutNoteId(i32);

impl From<NoteId> for OutNoteId {
    fn from(id: NoteId) -> OutNoteId {
        OutNoteId(id.0)
    }
}
