//! The server inside an app, on macOS: the app is this program, its main thread runs the trials,
//! and the units are Apple's own. Nothing makes a window or a sound.

#[cfg(all(feature = "in-app", target_os = "macos"))]
#[path = "in_app/macos.rs"]
mod macos;

/// A build without the in-app server, or another system, has nothing to try.
#[cfg(not(all(feature = "in-app", target_os = "macos")))]
mod macos {
    pub(crate) fn run_as_child() {}

    pub(crate) fn say_which_trial_panics() {}

    pub(crate) fn trials() -> Vec<libtest_mimic::Trial> {
        Vec::new()
    }
}

fn main() {
    // A trial of an app that ends runs this program again, as that app.
    macos::run_as_child();
    let mut arguments = libtest_mimic::Arguments::from_args();
    macos::say_which_trial_panics();
    // On the main thread.
    arguments.test_threads = Some(1);
    libtest_mimic::run(&arguments, macos::trials()).exit();
}
