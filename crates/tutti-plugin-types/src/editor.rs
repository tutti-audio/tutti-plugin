/// The size of a plugin's editor, in the unit of the window system the plugin draws into: points on macOS
/// ([`dpi::LogicalSize`]), pixels elsewhere ([`dpi::PhysicalSize`]).
///
/// Both formats give and take sizes in that unit (CLAP's `gui.h` per window api, VST 3's `ViewRect` per platform type), so
/// a size crosses with no scale factor, and the app gives it to its window in the same unit.
#[cfg(target_os = "macos")]
pub type EditorSize = dpi::LogicalSize<u32>;
/// The size of a plugin's editor, in the unit of the window system the plugin draws into: points on macOS
/// (`dpi::LogicalSize`), pixels elsewhere ([`dpi::PhysicalSize`]).
///
/// Both formats give and take sizes in that unit (CLAP's `gui.h` per window api, VST 3's `ViewRect` per platform type), so
/// a size crosses with no scale factor, and the app gives it to its window in the same unit.
#[cfg(not(target_os = "macos"))]
pub type EditorSize = dpi::PhysicalSize<u32>;
