//! Every case against every format that is on: one trial per (format, case), named `<format>::<case>`, and one per
//! format named `<format>::gaps` that holds the gap list to its count.
//!
//! `cargo build -p tutti-shared-plugin` first: the rig opens the witness's library, and a missing or stale one fails.

#![cfg_attr(
    any(feature = "clap", feature = "vst3"),
    allow(
        unsafe_code,
        reason = "the harness has no main thread: a trial makes the marker the host's main-thread calls take"
    )
)]

/// A block the cases run inside `assert_no_alloc` aborts the process on an allocation or a free.
#[cfg(any(feature = "clap", feature = "vst3"))]
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

#[cfg(not(any(feature = "clap", feature = "vst3")))]
fn main() {}

#[cfg(any(feature = "clap", feature = "vst3"))]
fn main() {
    use libtest_mimic::{Arguments, Failed, Trial};
    use tutti_plugin_contract::{Ctx, Format, Rig, cases, check_case, ratchet, spec};
    use tutti_rt_main_thread::MainThreadMarker;

    /// `gaps = N` of a format: how many cases it cannot pass. It only shrinks.
    fn expected_gaps(format: Format) -> usize {
        match format {
            #[cfg(feature = "clap")]
            Format::Clap => 0,
            #[cfg(feature = "vst3")]
            Format::Vst3 => 0,
        }
    }

    let mut trials = Vec::new();
    for &format in Format::ALL {
        for (name, case) in cases(format) {
            trials.push(Trial::test(format!("{format}::{name}"), move || {
                let rig = Rig::new();
                // SAFETY: the harness has no main thread; the host takes the marker as proof only, and a test is the
                // one place the repository makes it unchecked.
                let main = unsafe { MainThreadMarker::new_unchecked() };
                let ctx = Ctx {
                    rig: &rig,
                    format,
                    main,
                };
                check_case(spec::gaps(format), name, || case(&ctx)).map_err(Failed::from)
            }));
        }
        trials.push(Trial::test(format!("{format}::gaps"), move || {
            ratchet(format, spec::gaps(format), expected_gaps(format))
                .map_err(|problems| Failed::from(problems.join("\n")))
        }));
    }
    libtest_mimic::run(&Arguments::from_args(), trials).exit();
}
