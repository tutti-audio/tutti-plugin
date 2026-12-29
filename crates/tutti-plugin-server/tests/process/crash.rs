//! A crash answers everything with `Gone`, and a plugin's prints and reads touch nothing.

use std::sync::mpsc;
use tutti_plugin_types::StatePurpose;

use tutti_plugin_client::ErrorKind;
use tutti_plugin_db::Format;

use crate::support::*;

#[test]
fn a_crash_answers_every_open_reply_and_every_later_call_with_gone() {
    for format in FORMATS {
        let (plugin_files, server) = (PluginFiles::new(), server());
        let (woke, wakes) = mpsc::channel();
        let file = plugin_files.shared(format);
        let host = host().with_notify(move || {
            let _ = woke.send(());
        });
        let mut other = get(server.load(file.source(), &host)).0;
        assert!(server.exit_status().is_none());
        wakes.recv_timeout(LIMIT).expect("the wake of the load");

        let fault = plugin_files.fault(format, "crashes", "segfault");
        let crashing = server.load(fault.source(), &crate::support::host());
        let behind_it = other.ports();

        let error = answer(crashing).expect_err("the load crashed the server");
        assert_eq!(error.kind(), ErrorKind::Gone, "{format}: {error}");
        assert!(server.exit_status().is_some_and(|status| !status.success()));
        let error = answer(behind_it).expect_err("the other plugin's call");
        assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
        // The plugin that was there is told by its wake, and its calls answer at once.
        wakes.recv_timeout(LIMIT).expect("the wake of the end");
        let mut later = other.save(StatePurpose::Project);
        assert_eq!(
            later.try_wait().map(drop).map_err(|e| e.to_string()),
            Err(format!(
                "save: the server has ended ({})",
                server.exit_status().unwrap()
            ))
        );
        let error = answer(server.load(file.source(), &crate::support::host()))
            .expect_err("no server to load into");
        assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
    }
}

/// The calls that consume a value have none to give back once the server has ended.
#[test]
fn a_crash_gives_back_no_plugin() {
    for format in FORMATS {
        let (plugin_files, server) = (PluginFiles::new(), server());
        let file = plugin_files.shared(format);
        let mut inactive = load(&server, &file);
        let setup = crate::fault::setup_of(&mut inactive);
        let active = || {
            let plugin = load(&server, &file);
            get(plugin.activate::<f32>(setup.clone()))
        };
        let (deactivated, closed) = (active(), active());

        let fault = plugin_files.fault(format, "crashes", "segfault");
        let crashing = server.load(fault.source(), &host());
        let activate = inactive.activate::<f32>(setup.clone());
        let deactivate = deactivated.0.deactivate(deactivated.1);
        let close = closed.0.close(closed.1);

        let error = answer(crashing).expect_err("the load crashed the server");
        assert_eq!(error.kind(), ErrorKind::Gone, "{format}: {error}");
        let failed = answer(activate).expect_err("gone");
        assert_eq!(failed.error().kind(), ErrorKind::Gone, "{format}");
        assert!(failed.into_inner().is_none(), "{format}: activate");
        let failed = answer(deactivate).expect_err("gone");
        assert_eq!(failed.error().kind(), ErrorKind::Gone, "{format}");
        assert!(failed.into_inner().is_none(), "{format}: deactivate");
        let failed = answer(close).expect_err("gone");
        assert_eq!(failed.error().kind(), ErrorKind::Gone, "{format}");
        assert!(failed.into_inner().is_none(), "{format}: close");
    }
}

/// A process that keeps the server's end of the channel open, as another spawn of the app's can on macOS: no end of
/// file comes, and the exit of the server alone says it has ended.
#[test]
fn a_crash_is_seen_while_another_process_keeps_the_channel_open() {
    /// Ends the escaped copy when the test does.
    struct Release(std::path::PathBuf);
    impl Drop for Release {
        fn drop(&mut self) {
            let _ = std::fs::write(&self.0, b"");
        }
    }

    let (plugin_files, server) = (PluginFiles::new(), server());
    let release = Release(plugin_files.path("release"));
    let escaped = plugin_files.fault(
        Format::Clap,
        "escapes",
        &format!("fork-and-escape({})", release.0.display()),
    );
    let _ = answer(server.load(escaped.source(), &host()));
    let fault = plugin_files.fault(Format::Clap, "crashes", "segfault");
    let error = answer(server.load(fault.source(), &host())).expect_err("crashed");
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
}

#[test]
fn a_plugin_that_prints_or_reads_standard_input_does_not_touch_the_channel() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    for format in FORMATS {
        let mut shared = load(&server, &plugin_files.shared(format));
        for mode in ["print", "read-stdin"] {
            let fault = plugin_files.fault(format, mode, mode);
            // The fault plugin makes no instance, so the load fails, with the server still there.
            let error = answer(server.load(fault.source(), &host())).expect_err(mode);
            assert_ne!(error.kind(), ErrorKind::Gone, "{format} {mode}: {error}");
            get(shared.save(StatePurpose::Project));
        }
    }
}
