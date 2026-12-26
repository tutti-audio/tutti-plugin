use tutti_midi1::channel_voice::NoteNumber;

/// A name a plugin gives to a note, such as "Snare" for a key of a drum machine. You get these from
/// `note_names`.
///
/// `port`, `channel` and `key` are as in an [`Event`](crate::Event): `port` is the index of one of
/// the plugin's event input ports, and `channel` counts from 0. A `None` is every one.
///
/// # Examples
///
/// ```
/// use tutti_midi1::channel_voice::NoteNumber;
/// use tutti_plugin_types::NoteName;
///
/// /// The name to show on a key of your piano roll.
/// fn name_of(names: &[NoteName], port: u16, channel: u16, key: NoteNumber) -> Option<&str> {
///     names
///         .iter()
///         .find(|n| {
///             n.port.is_none_or(|p| p == port)
///                 && n.channel.is_none_or(|c| c == channel)
///                 && n.key.is_none_or(|k| k == key)
///         })
///         .map(|n| n.name.as_str())
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct NoteName {
    /// The name.
    pub name: String,
    /// The event port it is for, or every port.
    pub port: Option<u16>,
    /// The channel it is for, or every channel.
    pub channel: Option<u16>,
    /// The key it is for, or every key.
    pub key: Option<NoteNumber>,
}
