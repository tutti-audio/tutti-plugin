//! The host over the Audio Units that macOS has. Each trial runs on the program's main thread, as a unit wants, and
//! twice: with its units in this process, and in a separate one.

/// Lists the trials of a module.
#[cfg(all(feature = "au", target_os = "macos"))]
macro_rules! trials {
    ($($test:ident),* $(,)?) => {
        pub(crate) fn trials() -> Vec<libtest_mimic::Trial> {
            let mut trials = Vec::new();
            $(for process in [
                tutti_plugin_host::AudioUnitProcess::SystemDefault,
                tutti_plugin_host::AudioUnitProcess::Separate,
            ] {
                let name = format!("{process:?}::{}", stringify!($test));
                trials.push(libtest_mimic::Trial::test(name, move || {
                    ask_for(process);
                    $test();
                    Ok(())
                }));
            })*
            trials
        }
    };
}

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
