//! Every case against every format: one trial per (format, case), named `<format>::<case>`, and one per
//! format named `<format>::gaps` that holds the gap list to its count.
//!
//! `cargo build -p tutti-shared-plugin` first: the rig opens the test plugin's library, and a missing or stale one
//! fails.

#![allow(
    unsafe_code,
    reason = "the harness has no main thread: a trial makes the marker the host's main-thread calls take"
)]

mod single_component;

use libtest_mimic::{Arguments, Failed, Trial};
use std::path::PathBuf;
use std::time::Duration;

use tutti_plugin_client::Server;
use tutti_plugin_contract::{
    Ctx, Format, Hosting, Rig, Screen, cases, check_case, ratchet, server_cases,
    server_editor_cases, spec,
};
use tutti_rt_main_thread::MainThreadMarker;

/// A block the cases run inside `assert_no_alloc` aborts the process on an allocation or a free.
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

/// `gaps = N` of a format: how many cases it cannot pass. It only shrinks.
fn expected_gaps(format: Format) -> usize {
    match format {
        Format::Clap => 0,
        Format::Vst3 => 0,
        Format::Au => 0,
    }
}

/// The `contract-server` example, which cargo builds with the tests: `target/<profile>/examples`, beside the
/// directory the test binary is in.
fn server_path() -> PathBuf {
    let name = format!("contract-server{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().expect("the running executable's path");
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("examples").join(&name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| {
            panic!(
                "{name} was not found: build it (`cargo build -p tutti-plugin-contract --examples`)"
            )
        })
}

/// Only a server that hangs as it starts runs this out.
const LIMIT: Duration = Duration::from_secs(60);

fn main() {
    let mut trials = vec![
        Trial::test(
            "vst3::a_restored_editors_state_reaches_the_controller",
            || {
                single_component::reaches_the_controller();
                Ok(())
            },
        ),
        Trial::test(
            "vst3::a_plugin_with_no_edit_controller_has_one_part",
            || {
                single_component::no_edit_controller();
                Ok(())
            },
        ),
    ];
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
                    hosting: Hosting::InProcess,
                };
                check_case(spec::gaps(format), name, || case(&ctx)).map_err(Failed::from)
            }));
        }
        for (name, case) in server_cases(format) {
            trials.push(Trial::test(
                format!("{format}::server::{name}"),
                move || {
                    let rig = Rig::new();
                    // SAFETY: as above. The plugins are the server's, whose main thread is its own.
                    let main = unsafe { MainThreadMarker::new_unchecked() };
                    let server = Server::spawn(server_path(), LIMIT)
                        .unwrap_or_else(|e| panic!("the server does not start: {e}"));
                    let ctx = Ctx {
                        rig: &rig,
                        format,
                        main,
                        hosting: Hosting::Server(&server),
                    };
                    check_case(spec::gaps(format), name, || case(&ctx)).map_err(Failed::from)
                },
            ));
        }
        for (name, case) in server_editor_cases(format) {
            trials.push(Trial::test(
                format!("{format}::server::{name}"),
                move || {
                    let rig = Rig::new();
                    // SAFETY: as above.
                    let main = unsafe { MainThreadMarker::new_unchecked() };
                    let screen = Screen::new(&server_path());
                    let server = Server::spawn(screen.server(), LIMIT)
                        .unwrap_or_else(|e| panic!("the server does not start: {e}"));
                    let ctx = Ctx {
                        rig: &rig,
                        format,
                        main,
                        hosting: Hosting::Server(&server),
                    };
                    check_case(spec::gaps(format), name, || case(&ctx, &screen))
                        .map_err(Failed::from)
                },
            ));
        }
        trials.push(Trial::test(format!("{format}::gaps"), move || {
            ratchet(format, spec::gaps(format), expected_gaps(format))
                .map_err(|problems| Failed::from(problems.join("\n")))
        }));
    }
    libtest_mimic::run(&Arguments::from_args(), trials).exit();
}
