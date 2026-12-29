//! A plugin that hangs in a call: waits time out, nothing the app does waits, and a kill answers everything.

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use tutti_plugin_client::{
    ErrorKind, ExitCause, Server, State, StatePurpose, Timeouts, TryWaitError, WaitTimeoutError,
};
use tutti_plugin_db::Format;
use tutti_plugin_types::PluginSource;

use crate::fault::example;
use crate::support::*;

/// Runs `work` on a thread and fails when it does not end: the guard of a call that must not wait.
fn ends(what: &str, work: impl FnOnce() + Send + 'static) {
    let (done, finished) = mpsc::channel();
    let thread = thread::spawn(move || {
        work();
        let _ = done.send(());
    });
    finished
        .recv_timeout(LIMIT)
        .unwrap_or_else(|e| panic!("{what} did not end: {e}"));
    thread.join().expect("no panic");
}

#[test]
fn a_timeout_leaves_the_reply_usable() {
    for format in FORMATS {
        let (plugin_files, server) = (PluginFiles::new(), server());
        let mut other = load(&server, &plugin_files.shared(format));
        let release = plugin_files.path("release");
        let fault = plugin_files.fault(
            format,
            "waits",
            &format!("wait-for-file({})", release.display()),
        );
        let loading = server.load(fault.source(), &host());
        let mut ports = other.ports();
        // The server's main thread waits for a file that is not there.
        assert!(matches!(
            ports.wait_timeout(Duration::from_millis(100)),
            Err(WaitTimeoutError::Timeout)
        ));
        assert!(matches!(ports.try_wait(), Err(TryWaitError::Pending)));
        std::fs::write(&release, b"").unwrap();
        let error = answer(loading).expect_err("the fault plugin makes no instance");
        assert_ne!(error.kind(), ErrorKind::Gone, "{error}");
        assert_eq!(get(ports).audio_inputs.len(), 2);
    }
}

#[test]
fn a_kill_answers_what_a_hung_plugin_keeps_waiting() {
    for format in FORMATS {
        let (plugin_files, server) = (PluginFiles::new(), server());
        let mut other = load(&server, &plugin_files.shared(format));
        let fault = plugin_files.fault(format, "hangs", "hang");
        let loading = server.load(fault.source(), &host());
        let ports = other.ports();
        server.kill();
        for error in [
            answer(loading).map(drop).expect_err("killed"),
            answer(ports).map(drop).expect_err("killed"),
            answer(other.save(StatePurpose::Project))
                .map(drop)
                .expect_err("killed"),
        ] {
            assert_eq!(error.kind(), ErrorKind::Gone, "{format}: {error}");
        }
        assert!(server.exit_status().is_some());
    }
}

/// The writer is stuck in a message the server never takes, and the limits are judged elsewhere.
#[test]
fn a_limit_ends_a_server_that_stopped_reading() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let mut plugin = load(&server, &plugin_files.shared(Format::Clap));
    let fault = plugin_files.fault(Format::Clap, "hangs", "hang");
    let second = Duration::from_secs(1);
    server.set_timeouts(
        Timeouts::new()
            .with_call(second)
            .with_load(second)
            .with_block(second),
    );
    let loading = server.load(fault.source(), &host());
    let long = State::new(vec![1; 1 << 20]);
    let replies: Vec<_> = (0..8)
        .map(|_| plugin.restore(&long, StatePurpose::Project))
        .collect();
    answer(loading).map(drop).expect_err("killed");
    assert_eq!(
        answer(server.ended()).expect("ended").cause(),
        ExitCause::TimedOut
    );
    drop(replies);
}

/// The calls queue far more than the channel's buffers take, to a plugin that hangs.
#[test]
fn no_call_and_no_drop_waits_for_a_hung_plugin() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let mut plugin = load(&server, &plugin_files.shared(Format::Clap));
    let fault = plugin_files.fault(Format::Clap, "hangs", "hang");
    ends("a call or a drop", move || {
        let loading = server.load(fault.source(), &host());
        let long = State::new(vec![1; 1 << 20]);
        let replies: Vec<_> = (0..32)
            .map(|_| plugin.restore(&long, StatePurpose::Project))
            .collect();
        let closing = load_nothing(&server);
        drop(plugin);
        drop(replies);
        drop(closing);
        drop(loading);
        drop(server);
    });
}

fn load_nothing(server: &Server) -> impl Sized {
    let plugin_files = PluginFiles::new();
    let file = plugin_files.shared(Format::Clap);
    server.load(file.source(), &host())
}

/// A server that reads nothing: only the client's own writer keeps a call from waiting.
#[test]
fn no_call_waits_for_a_server_that_reads_nothing() {
    let plugin_files = PluginFiles::new();
    let deaf = plugin_files.path(&format!("fake-deaf{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(example("plugin-server-fake"), &deaf).unwrap();
    let server = Server::spawn(deaf, Timeouts::new().with_spawn(LIMIT))
        .wait()
        .expect("it says hello");
    let file = plugin_files.shared(Format::Clap);
    ends("a call or a drop", move || {
        // Each load's message is a megabyte of path.
        let long = "a".repeat(1 << 20);
        let replies: Vec<_> = (0..32)
            .map(|_| server.load(PluginSource::new(&long).with_id(file.id.clone()), &host()))
            .collect();
        drop(server);
        drop(replies);
    });
}
