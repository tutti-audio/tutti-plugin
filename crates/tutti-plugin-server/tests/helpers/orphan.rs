//! A client that the test can see die, or that ends after a plugin left a helper behind. The server
//! inherits its standard output, so the test reads that to its end to know everything is gone.
//!
//! `plugin-server-orphan <what> <server> <format> <file> [<file>]`

use std::process::ExitCode;
use std::time::Duration;

use tutti_plugin_client::{ErrorKind, Notice, Report, Server, State, StatePurpose, Timeouts};
use tutti_plugin_db::{ClapId, ClassUid, PluginId};
use tutti_plugin_types::{Host, PluginSource};
use tutti_shared_plugin::transcript::{self, Saved};

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let what = args[0].to_str().expect("a word");
    let server = Server::spawn(
        &args[1],
        Timeouts::new().with_spawn(Duration::from_secs(60)),
    )
    .wait()
    .expect("the server starts");
    let id = match args[2].to_str() {
        Some("CLAP") => PluginId::Clap(ClapId::new("tutti.fault".to_owned()).expect("an id")),
        _ => {
            let mut bytes = *b"tutti-fault-0001";
            if cfg!(windows) {
                bytes[..4].reverse();
                bytes[4..6].reverse();
                bytes[6..8].reverse();
            }
            PluginId::Vst3(ClassUid::from(bytes))
        }
    };
    let load = |file: &std::ffi::OsString| {
        let source = PluginSource::new(file).with_id(id.clone());
        server.load(source, &Host::new("orphan", "1.0"))
    };
    match what {
        // The shared plugin asks for a menu, and the process exits with it open and nothing dropped.
        "menu" => {
            let mut bytes = *b"tutti-shared-cmp";
            if cfg!(windows) {
                bytes[..4].reverse();
                bytes[4..6].reverse();
                bytes[6..8].reverse();
            }
            let id = match args[2].to_str() {
                Some("CLAP") => {
                    PluginId::Clap(ClapId::new("tutti.shared".to_owned()).expect("an id"))
                }
                _ => PluginId::Vst3(ClassUid::from(bytes)),
            };
            let source = PluginSource::new(&args[3]).with_id(id);
            let (mut plugin, mut reports) = server
                .load(source, &Host::new("orphan", "1.0"))
                .wait()
                .expect("loaded");
            // The script value 96 asks for a menu.
            let mut values = [0.0; 6];
            values[4] = 96.0 / 255.0;
            let blob = transcript::encode(&Saved {
                values,
                ..Saved::default()
            });
            plugin
                .restore(&State::new(blob), StatePurpose::Project)
                .wait()
                .expect("restored");
            let notices: Vec<Notice> = std::iter::from_fn(|| reports.try_next())
                .filter_map(|report| match report {
                    Report::Notice(notice) => Some(notice),
                    _ => None,
                })
                .collect();
            assert!(
                notices
                    .iter()
                    .any(|n| matches!(n, Notice::MenuRequested(_))),
                "{notices:?}"
            );
            std::process::exit(0);
        }
        // The first file hangs the server's main thread; the test then kills this process.
        "die" => {
            let _open = load(&args[3]);
            loop {
                std::thread::park();
            }
        }
        // The first file leaves a helper behind; then every handle is dropped.
        "drop" => {
            let _ = load(&args[3]).wait();
        }
        // The first file leaves a helper behind, the second crashes the server. No drop kills anything after that.
        "crash" => {
            let _ = load(&args[3]).wait();
            let error = load(&args[4]).wait().expect_err("the server crashed");
            assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
        }
        other => panic!("no such thing to do: {other}"),
    }
    ExitCode::SUCCESS
}
