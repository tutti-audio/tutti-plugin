/// The size of a plugin's window, in the unit your platform uses for windows: points on macOS,
/// pixels elsewhere.
///
/// Give it to your own window as it is, without scaling it.
#[cfg(target_os = "macos")]
pub type EditorSize = dpi::LogicalSize<u32>;
/// The size of a plugin's window, in the unit your platform uses for windows: points on macOS,
/// pixels elsewhere.
///
/// Give it to your own window as it is, without scaling it.
#[cfg(not(target_os = "macos"))]
pub type EditorSize = dpi::PhysicalSize<u32>;
