//! A crash answers everything with `Gone`, and a plugin's prints and reads touch nothing.

use std::sync::mpsc;

use tutti_plugin_client::ErrorKind;
use tutti_plugin_db::Format;

use crate::support::*;

#[test]
fn a_crash_answers_every_open_reply_and_every_later_call_with_gone() {
    for format in FORMATS {
        let (rig, server) = (Rig::new(), server());
        let (woke, wakes) = mpsc::channel();
        let file = rig.shared(format);
        let host = host().with_wake(move || {
            let _ = woke.send(());
        });
        let mut other = get(server.load(&file.path, &file.id, host));
        assert!(server.exit().is_none());
        wakes.recv_timeout(LIMIT).expect("the wake of the load");

        let fault = rig.fault(format, "crashes", "segfault");
        let crashing = server.load(&fault.path, &fault.id, crate::support::host());
        let behind_it = other.ports();

        let error = answer(crashing).expect_err("the load crashed the server");
        assert_eq!(error.kind(), ErrorKind::Gone, "{format}: {error}");
        assert!(server.exit().is_some_and(|status| !status.success()));
        let error = answer(behind_it).expect_err("the other plugin's call");
        assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
        // The plugin that was there is told by its wake, and its calls answer at once.
        wakes.recv_timeout(LIMIT).expect("the wake of the end");
        let later = other.save();
        assert_eq!(
            later.try_recv().map(drop).map_err(|e| e.to_string()),
            Err(format!(
                "save: the server has ended ({})",
                server.exit().unwrap()
            ))
        );
        let error = answer(server.load(&file.path, &file.id, crate::support::host()))
            .expect_err("no server to load into");
        assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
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

    let (rig, server) = (Rig::new(), server());
    let release = Release(rig.path("release"));
    let escaped = rig.fault(
        Format::Clap,
        "escapes",
        &format!("fork-and-escape({})", release.0.display()),
    );
    let _ = answer(server.load(&escaped.path, &escaped.id, host()));
    let fault = rig.fault(Format::Clap, "crashes", "segfault");
    let error = answer(server.load(&fault.path, &fault.id, host())).expect_err("crashed");
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
}

#[test]
fn a_plugin_that_prints_or_reads_standard_input_does_not_touch_the_channel() {
    let (rig, server) = (Rig::new(), server());
    for format in FORMATS {
        let mut shared = load(&server, &rig.shared(format));
        for mode in ["print", "read-stdin"] {
            let fault = rig.fault(format, mode, mode);
            // The fault plugin makes no instance, so the load fails, with the server still there.
            let error = answer(server.load(&fault.path, &fault.id, host())).expect_err(mode);
            assert_ne!(error.kind(), ErrorKind::Gone, "{format} {mode}: {error}");
            get(shared.save());
        }
    }
}
