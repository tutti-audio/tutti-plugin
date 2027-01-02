//! A slot over the Audio Units that macOS has, in this process. Each trial runs on the program's
//! main thread, as a unit wants.

#[cfg(all(feature = "au", target_os = "macos"))]
mod macos;

/// A build without Audio Units has nothing to try.
#[cfg(not(all(feature = "au", target_os = "macos")))]
mod macos {
    pub(crate) fn trials() -> Vec<libtest_mimic::Trial> {
        Vec::new()
    }
}

fn main() {
    let mut arguments = libtest_mimic::Arguments::from_args();
    // On the main thread.
    arguments.test_threads = Some(1);
    libtest_mimic::run(&arguments, macos::trials()).exit();
}
