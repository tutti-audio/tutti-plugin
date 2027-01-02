//! Every case against every format: one trial per (format, case), named `<format>::<case>`, and one per
//! format named `<format>::gaps` that holds the gap list to its count.
//!
//! `cargo build -p tutti-shared-plugin` first: the cases open the test plugin's library, and a
//! missing or stale one fails.

#![allow(
    unsafe_code,
    reason = "a trial opens a test plugin's library to call its exports"
)]

#[cfg(target_os = "macos")]
mod separate;
mod single_component;

use libtest_mimic::{Arguments, Failed, Trial};
use std::path::PathBuf;
use std::time::Duration;

use tutti_plugin_client::{Server, Timeouts};
use tutti_plugin_contract::{
    CaseContext, Format, Hosting, PluginFiles, Screen, cases, check_case, ratchet, server_cases,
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

fn main_thread() -> MainThreadMarker {
    MainThreadMarker::new().expect("a trial runs on the main thread")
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
    #[cfg(target_os = "macos")]
    trials.push(Trial::test(
        "au::a_unit_of_this_process_is_not_loaded_as_separate",
        || {
            separate::a_unit_of_this_process_is_refused();
            Ok(())
        },
    ));
    for &format in Format::ALL {
        for (name, case) in cases(format) {
            trials.push(Trial::test(format!("{format}::{name}"), move || {
                let plugin_files = PluginFiles::new();
                let main = main_thread();
                let context = CaseContext {
                    plugin_files: &plugin_files,
                    format,
                    main,
                    hosting: Hosting::InProcess,
                };
                check_case(spec::gaps(format), name, || case(&context)).map_err(Failed::from)
            }));
        }
        for (name, case) in server_cases(format) {
            trials.push(Trial::test(
                format!("{format}::server::{name}"),
                move || {
                    let plugin_files = PluginFiles::new();
                    let main = main_thread();
                    let server = Server::spawn(server_path(), Timeouts::new().with_spawn(LIMIT))
                        .wait()
                        .unwrap_or_else(|e| panic!("the server does not start: {e}"));
                    let context = CaseContext {
                        plugin_files: &plugin_files,
                        format,
                        main,
                        hosting: Hosting::Server(&server),
                    };
                    check_case(spec::gaps(format), name, || case(&context)).map_err(Failed::from)
                },
            ));
        }
        for (name, case) in server_editor_cases(format) {
            trials.push(Trial::test(
                format!("{format}::server::{name}"),
                move || {
                    let plugin_files = PluginFiles::new();
                    let main = main_thread();
                    let screen = Screen::new(&server_path());
                    let server = Server::spawn(screen.server(), Timeouts::new().with_spawn(LIMIT))
                        .wait()
                        .unwrap_or_else(|e| panic!("the server does not start: {e}"));
                    let context = CaseContext {
                        plugin_files: &plugin_files,
                        format,
                        main,
                        hosting: Hosting::Server(&server),
                    };
                    check_case(spec::gaps(format), name, || case(&context, &screen))
                        .map_err(Failed::from)
                },
            ));
        }
        trials.push(Trial::test(format!("{format}::gaps"), move || {
            ratchet(format, spec::gaps(format), expected_gaps(format))
                .map_err(|problems| Failed::from(problems.join("\n")))
        }));
    }
    let mut arguments = Arguments::from_args();
    // On the main thread, which an Audio Unit in this process wants.
    arguments.test_threads = Some(1);
    libtest_mimic::run(&arguments, trials).exit();
}
