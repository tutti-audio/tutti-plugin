use rgb::RGBA8;

/// The name and colour of the track a plugin is on, which you give to the plugin with `set_track`.
///
/// Some plugins show them in their window, or name themselves after the track.
///
/// # Examples
///
/// ```
/// use tutti_plugin_types::TrackInfo;
/// use tutti_plugin_types::rgb::RGBA8;
///
/// let track = TrackInfo {
///     name: Some("Drums".into()),
///     color: Some(RGBA8::new(230, 80, 40, 255)),
/// };
/// # let _ = track;
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TrackInfo {
    /// The track's name, without a NUL byte. A CLAP plugin takes less than 256 bytes.
    pub name: Option<String>,
    /// The track's colour. An opaque colour has an alpha of 255.
    pub color: Option<RGBA8>,
}
