//! The plugins the operating system lists itself: the Audio Units. Its list says what each one is,
//! so none is opened.

use tutti_plugin_db::PluginRecord;

#[cfg(all(feature = "au", target_os = "macos"))]
mod au;

/// The plugins of the system's list; `None` in a build with no Audio Units, or on a system without
/// them.
pub(crate) fn registered_plugins() -> Option<Vec<PluginRecord>> {
    #[cfg(all(feature = "au", target_os = "macos"))]
    return Some(au::plugins());
    #[cfg(not(all(feature = "au", target_os = "macos")))]
    None
}
