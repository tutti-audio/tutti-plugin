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
