//! The scanner as an app uses it: its public API, over real processes.

#[path = "../common/tree.rs"]
mod tree;

mod presets;
#[cfg(all(feature = "au", target_os = "macos"))]
mod registered;
mod scanner;
mod stream;
mod threads;
