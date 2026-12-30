//! The end of a server, told once: to each plugin's stream and to who awaits it. And the limits
//! past which a server is killed as hanging.

use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use tutti_plugin_client::futures_core::Stream;
use tutti_plugin_client::tutti_buffers::MaxBlock;
use tutti_plugin_client::tutti_plugin_types::{Layout, Setup};
use tutti_plugin_client::tutti_units::{SampleRate, Samples};
use tutti_plugin_client::{ErrorKind, Exit, ExitCause, Process, Report, Reports, Timeouts};

use tutti_plugin_db::Format;

use crate::support::*;

const SHORT: Duration = Duration::from_millis(500);

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// The next of the stream, waited for as an executor would.
#[track_caller]
fn next(reports: &mut Reports) -> Option<Report> {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut cx = Context::from_waker(&waker);
    let until = Instant::now() + LIMIT;
    loop {
        if let Poll::Ready(report) = std::pin::Pin::new(&mut *reports).poll_next(&mut cx) {
            return report;
        }
        assert!(Instant::now() < until, "no report came");
        thread::park_timeout(LIMIT);
    }
}

/// How the server ended, as the stream says it once, last.
#[track_caller]
fn end_of(reports: &mut Reports) -> Exit {
    let exit = loop {
        match next(reports) {
            Some(Report::Ended(exit)) => break exit,
            Some(_) => {}
            None => panic!("the stream ended without saying how the server did"),
        }
    };
    assert_eq!(next(reports), None);
    assert!(reports.is_closed());
    exit
}

#[test]
fn a_crash_is_told_to_every_stream_and_to_who_awaits_it() {
    for format in FORMATS {
        let (plugin_files, server) = (PluginFiles::new(), server());
        let file = plugin_files.shared(format);
        let (_first, mut first) = reported(&server, &file, &host());
        let (_second, mut second) = reported(&server, &file, &host());
        let awaited = server.ended();
        let fault = plugin_files.fault(format, "crashes", "segfault");
        let error = answer(server.load(fault.source(), &host())).expect_err("crashed");
        assert_eq!(error.kind(), ErrorKind::Gone, "{format}: {error}");

        let exit = end_of(&mut first);
        assert_eq!(exit.cause(), ExitCause::Exited, "{format}");
        assert!(!exit.status().expect("a status").success(), "{format}");
        assert_eq!(end_of(&mut second), exit, "{format}");
        assert_eq!(get(awaited), exit, "{format}");
        assert_eq!(get(server.ended()), exit, "{format}: asked after the end");
    }
}

#[test]
fn a_server_past_the_load_limit_is_killed() {
    for format in FORMATS {
        let (plugin_files, server) = (PluginFiles::new(), server());
        let (_other, mut reports) = reported(&server, &plugin_files.shared(format), &host());
        server.set_timeouts(Timeouts::new().with_load(SHORT));
        let fault = plugin_files.fault(format, "hangs", "hang");
        let error = answer(server.load(fault.source(), &host())).expect_err("hangs");
        assert_eq!(error.kind(), ErrorKind::Gone, "{format}: {error}");
        assert_eq!(
            end_of(&mut reports).cause(),
            ExitCause::TimedOut,
            "{format}"
        );
    }
}

/// A quick call queued behind a slow load waits with it: its own limit counts from the load's
/// answer.
#[test]
fn a_limit_counts_for_the_oldest_call_alone() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let mut other = load(&server, &plugin_files.shared(Format::Clap));
    server.set_timeouts(Timeouts::new().with_call(SHORT).with_load(LIMIT));
    let release = plugin_files.path("release");
    let mode = format!("wait-for-file({})", release.display());
    let loading = server.load(
        plugin_files.fault(Format::Clap, "slow", &mode).source(),
        &host(),
    );
    let ports = other.ports();
    thread::sleep(SHORT * 3);
    assert_eq!(server.exit_status(), None, "a healthy server was killed");
    std::fs::write(&release, b"").expect("the file");
    answer(loading).map(drop).expect_err("no instance");
    get(ports);
}

/// Without limits a hung server stays until it is killed, which a thread that may not wait can do.
#[test]
fn a_server_without_limits_is_not_killed_and_a_killer_kills_it() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let (_other, mut reports) = reported(&server, &plugin_files.shared(Format::Clap), &host());
    server.set_timeouts(
        Timeouts::new()
            .without_load()
            .without_call()
            .without_block(),
    );
    let loading = server.load(
        plugin_files.fault(Format::Clap, "hangs", "hang").source(),
        &host(),
    );
    thread::sleep(SHORT * 3);
    assert_eq!(server.exit_status(), None);
    assert_eq!(reports.try_next(), None);

    let killer = server.killer();
    thread::spawn(move || assert_no_alloc::assert_no_alloc(|| killer.kill()))
        .join()
        .expect("no allocation");
    assert_eq!(end_of(&mut reports).cause(), ExitCause::Killed);
    let error = answer(loading).map(drop).expect_err("killed");
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
}

#[test]
fn a_block_past_its_limit_ends_the_server() {
    let (plugin_files, server) = (PluginFiles::new(), server());
    let release = plugin_files.path("never");
    let mode = format!("wait-in-process({})", release.display());
    let (mut plugin, mut reports) = reported(
        &server,
        &plugin_files.fault(Format::Clap, "block", &mode),
        &host(),
    );
    let ports = get(plugin.ports());
    // No input is active, so a block needs no audio.
    let layout = Layout::new(
        &ports,
        vec![None; ports.audio_inputs.len()],
        Layout::default_for(&ports).outputs().to_vec(),
    )
    .expect("an entry for each port");
    let setup = Setup::new(
        SampleRate::HZ_44100,
        MaxBlock::new(Samples::new(64)).expect("a block size"),
        layout,
    );
    let (_controller, mut processor) = get(plugin.activate::<f32>(setup));
    server.set_timeouts(Timeouts::new().with_block(SHORT));
    // Idle for longer than the limit: no block is running, so nothing is wrong.
    thread::sleep(SHORT * 3);
    assert_eq!(server.exit_status(), None, "an idle server was killed");

    processor
        .send(Process::new(Samples::new(64)))
        .expect("sent");
    assert_eq!(end_of(&mut reports).cause(), ExitCause::TimedOut);
    let error = processor.flush().expect_err("gone");
    assert_eq!(error.kind(), ErrorKind::Gone, "{error}");
}

/// Who asked for the values hears that the reading failed, before it hears of the end.
#[test]
fn of_readings_that_fail_the_newest_is_reported_with_its_error() {
    for format in FORMATS {
        let (plugin_files, server) = (PluginFiles::new(), server());
        let (mut plugin, mut reports) = reported(&server, &plugin_files.shared(format), &host());
        let setup = Setup::new(
            SampleRate::HZ_44100,
            MaxBlock::new(Samples::new(64)).expect("a block size"),
            Layout::default_for(&get(plugin.ports())),
        );
        let (mut controller, _processor) = get(plugin.activate::<f32>(setup));
        server.set_timeouts(Timeouts::new().without_load().without_call());
        // Its load never ends, so the reading is not answered before the server is gone.
        let fault = plugin_files.fault(format, "hangs", "hang");
        let _loading = server.load(fault.source(), &host());
        controller.read_values().expect("asked");
        let asked = controller.read_values().expect("asked");
        server.kill();

        let mut readings = Vec::new();
        loop {
            match next(&mut reports) {
                Some(Report::ValuesRead { at, values }) => readings.push((at, values)),
                Some(Report::Ended(_)) => break,
                Some(_) => {}
                None => panic!("the stream ended without saying how the server did"),
            }
        }
        // The first may have been taken before the second took its place, but never after it.
        let Some((at, Err(error))) = readings.last() else {
            panic!("{format}: {readings:?}");
        };
        assert_eq!((*at, error.kind()), (asked, ErrorKind::Gone), "{format}");
    }
}
