use tutti_units::Unit;

/// The id an app gives one note, to aim later events at it: `0..=i32::MAX`.
///
/// An event without an id holds `None`, which CLAP and VST 3 both write as `-1`.
///
/// ```
/// use tutti_plugin_types::NoteId;
///
/// assert_eq!(NoteId::new(5).map(NoteId::get), Some(5));
/// assert_eq!(NoteId::new(-1), None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Unit)]
#[unit(range(min = 0, max = 2147483647))]
#[unit(Serde(feature = "serde"))]
pub struct NoteId(i32);

/// The id a plugin names a note of its own output by: any `i32` but -1, which is no id (`Option<OutNoteId>`).
///
/// It keeps what the plugin sent. A plugin may name a note with the [`NoteId`] the host gave it, or with an id of its
/// own, which may be negative (VST 3 keeps `-10000..=-1000` for the ids a plugin makes). It is not a [`NoteId`], and
/// there is no conversion to one.
///
/// ```
/// use tutti_plugin_types::OutNoteId;
///
/// assert_eq!(OutNoteId::new(-1000).map(OutNoteId::get), Some(-1000));
/// assert_eq!(OutNoteId::new(-1), None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Unit)]
#[unit(range(what = "an i32 other than -1", valid = |raw| raw != -1))]
#[unit(Serde(feature = "serde"))]
pub struct OutNoteId(i32);
