use std::ffi::c_void;
use std::future::Future;
use std::pin::Pin;
use std::process::Command;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use core_foundation_sys::base::kCFAllocatorDefault;
use core_foundation_sys::date::CFAbsoluteTimeGetCurrent;
use core_foundation_sys::runloop::{
    CFRunLoopAddTimer, CFRunLoopGetCurrent, CFRunLoopTimerContext, CFRunLoopTimerCreate,
    CFRunLoopTimerRef, kCFRunLoopDefaultMode,
};
use libtest_mimic::Trial;
use objc2_app_kit::{NSApplication, NSEventTrackingRunLoopMode, NSModalPanelRunLoopMode};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop, NSRunLoopMode};
use tutti_plugin_client::tutti_buffers::{ChannelCount, MaxBlock, Planes, PlanesMut};
use tutti_plugin_client::tutti_plugin_db::{AuId, PluginId};
use tutti_plugin_client::tutti_units::{SampleRate, Samples};
use tutti_plugin_client::{
    Capacity, Close, Controller, ErrorKind, ExitCause, Host, Layout, Loaded, Output, Process,
    Processor, Reply, Server, Setup, StatePurpose, Timeouts, TryWaitError, load_in_app,
};
use tutti_plugin_server::{InAppServer, MainThreadMarker};

/// Longer than anything here takes, so that a trial that would hang fails.
const LONG: Duration = Duration::from_secs(60);
const FRAMES: usize = 256;
/// Set for the program that is the app of a trial of its end.
const QUITTING: &str = "TUTTI_IN_APP_QUITS_BY";
/// What that app prints once its unit plays, before it ends.
const PLAYING: &str = "the unit plays; the app ends";

fn delay() -> PluginId {
    PluginId::Au(AuId {
        kind: *b"aufx",
        subtype: *b"dely",
        manufacturer: *b"appl",
    })
}

fn server() -> InAppServer {
    let main = MainThreadMarker::new().expect("the main thread");
    let deadline = Instant::now() + LONG;
    loop {
        // One that an earlier trial dropped ends as the loop turns.
        match InAppServer::new(main) {
            Err(error) if error.kind() == ErrorKind::Busy && Instant::now() < deadline => {
                turn(default_mode(), Duration::from_millis(10));
            }
            server => return server.expect("a server"),
        }
    }
}

fn default_mode() -> &'static NSRunLoopMode {
    // SAFETY: a constant the system defines.
    unsafe { NSDefaultRunLoopMode }
}

/// Runs the app's loop in `mode` until it has done one thing or `longest` has passed.
fn turn(mode: &NSRunLoopMode, longest: Duration) {
    let until = NSDate::dateWithTimeIntervalSinceNow(longest.as_secs_f64());
    NSRunLoop::currentRunLoop().runMode_beforeDate(mode, &until);
}

/// Runs the app's loop in `mode` until `reply` is answered.
fn drive_in<T, E: std::fmt::Debug>(reply: &mut Reply<T, E>, mode: &NSRunLoopMode) -> Result<T, E> {
    let deadline = Instant::now() + LONG;
    loop {
        match reply.try_wait() {
            Ok(value) => return Ok(value),
            Err(TryWaitError::Failed(error)) => return Err(error),
            Err(TryWaitError::Pending) => {
                assert!(Instant::now() < deadline, "no answer in time");
                turn(mode, Duration::from_millis(10));
            }
        }
    }
}

fn drive<T, E: std::fmt::Debug>(reply: &mut Reply<T, E>) -> Result<T, E> {
    drive_in(reply, default_mode())
}

fn is_pending<T, E>(reply: &mut Reply<T, E>) -> bool {
    let mut context = Context::from_waker(Waker::noop());
    matches!(Pin::new(reply).poll(&mut context), Poll::Pending)
}

fn host() -> Host {
    Host::new("trial", "1.0")
}

fn load(server: &InAppServer) -> Loaded {
    let mut loading = load_in_app(&server.connector(), delay(), &host(), Timeouts::new());
    drive(&mut loading).expect("the delay loads")
}

/// A server with one delay, playing.
fn playing(server: &InAppServer) -> (Server, Controller, Processor<f32>) {
    let loaded = load(server);
    let layout = Layout::default_for(&loaded.ports);
    let block = MaxBlock::new(Samples::new(FRAMES)).expect("a block size");
    let setup = Setup::new(SampleRate::HZ_48000, block, layout);
    let mut activating = loaded.plugin.activate::<f32>(setup);
    let (controller, mut processor) = drive(&mut activating).expect("activates");
    render(&mut processor).expect("a block");
    (loaded.server, controller, processor)
}

/// One stereo block, waited for here: its audio thread needs nothing of this one.
fn render(processor: &mut Processor<f32>) -> Result<(), ErrorKind> {
    let samples = [0.25; 2 * FRAMES];
    let inputs = [Planes::new(&samples, ChannelCount::STEREO).expect("planes")];
    let mut audio = vec![0.0; 2 * FRAMES];
    let mut outputs = [PlanesMut::new(&mut audio, ChannelCount::STEREO).expect("planes")];
    processor
        .send(Process::new(Samples::new(FRAMES)).audio_in(&inputs))
        .map_err(|error| error.kind())?;
    processor
        .recv_deadline(
            Instant::now() + LONG,
            &mut outputs,
            &mut Output::new(&Capacity::default()),
        )
        .map(drop)
        .map_err(|error| error.kind())
}

fn a_unit_loads_renders_saves_and_closes() {
    let server = server();
    let (client, mut controller, mut processor) = playing(&server);
    for _ in 0..100 {
        render(&mut processor).expect("a block");
    }
    drive(&mut controller.save(StatePurpose::Project)).expect("saves");
    let mut closing = controller.close(processor);
    drive(&mut closing).expect("closes");
    assert_eq!(server.leaked_units(), 0);
    drop(client);
}

fn no_wait_blocks_while_the_server_is_there() {
    let server = server();
    let loading = load_in_app(&server.connector(), delay(), &host(), Timeouts::new());
    let started = Instant::now();
    let error = loading.wait().expect_err("at once");
    assert_eq!(error.kind(), ErrorKind::WrongThread);
    assert!(started.elapsed() < LONG / 2);
}

fn what_is_not_an_audio_unit_and_an_editor_are_unsupported() {
    let server = server();
    let mut loading = load_in_app(&server.connector(), "Synth.clap", &host(), Timeouts::new());
    let error = drive(&mut loading).expect_err("a CLAP plugin");
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    let mut loaded = load(&server);
    assert!(loaded.plugin.editor().is_none());
}

fn a_dropped_server_ends_its_connections_and_another_follows() {
    let first = server();
    let (client, controller, mut processor) = playing(&first);
    let main = MainThreadMarker::new().expect("the main thread");
    assert_eq!(
        InAppServer::new(main).expect_err("one already").kind(),
        ErrorKind::Busy
    );
    let connector = first.connector();
    drop(first);
    let exit = drive(&mut client.ended()).expect("it ends");
    assert_eq!(exit.cause(), ExitCause::Exited);
    assert_eq!(render(&mut processor), Err(ErrorKind::Gone));
    let mut refused = Server::connect(&connector, Timeouts::new());
    assert_eq!(
        drive(&mut refused).expect_err("no server").kind(),
        ErrorKind::Gone
    );
    let second = server();
    load(&second);
    drop(controller);
}

fn a_killed_connection_ends_and_the_others_go_on() {
    let server = server();
    let (killed, _controller, mut processor) = playing(&server);
    let (_kept, _other_controller, mut other) = playing(&server);
    killed.kill();
    assert_eq!(render(&mut processor), Err(ErrorKind::Gone));
    let exit = drive(&mut killed.ended()).expect("it ends");
    assert_eq!(exit.cause(), ExitCause::Killed);
    render(&mut other).expect("the other plays on");
}

/// Whether a unit is made while the loop runs in the mode of a modal panel or of a menu held open.
fn a_load_answers_in_the_modal_and_tracking_modes() {
    // It is what puts those modes among the common ones.
    let main = objc2::MainThreadMarker::new().expect("the main thread");
    let _app = NSApplication::sharedApplication(main);
    let server = server();
    // SAFETY: constants the system defines.
    let modes = unsafe { [NSModalPanelRunLoopMode, NSEventTrackingRunLoopMode] };
    for mode in modes {
        let mut loading = load_in_app(&server.connector(), delay(), &host(), Timeouts::new());
        drive_in(&mut loading, mode).expect("loads in that mode");
    }
}

/// What the callback that nests the loop works with, and what it saw.
struct Nested {
    halves: Option<(Controller, Processor<f32>)>,
    server: InAppServer,
    closing: Option<Close<f32>>,
    was_pending: Option<bool>,
}

/// A close made while a callback of the loop's runs the loop itself, as a dialog does, waits for
/// the loop to be at its top again; what ends nothing is answered meanwhile.
fn a_close_waits_while_the_loop_is_nested() {
    extern "C" fn nest(_: CFRunLoopTimerRef, info: *mut c_void) {
        // SAFETY: the context below, which outlives the timer's one firing.
        let nested = unsafe { &mut *info.cast::<Nested>() };
        // A load turns the loop, here from inside its own callback.
        load(&nested.server);
        let (controller, processor) = nested.halves.take().expect("playing");
        let mut closing = controller.close(processor);
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(1) {
            turn(default_mode(), Duration::from_millis(10));
        }
        nested.was_pending = Some(is_pending(&mut closing));
        nested.closing = Some(closing);
    }

    let server = server();
    let (_client, controller, processor) = playing(&server);
    let mut nested = Box::new(Nested {
        halves: Some((controller, processor)),
        server,
        closing: None,
        was_pending: None,
    });
    let mut context = CFRunLoopTimerContext {
        version: 0,
        info: std::ptr::from_mut(&mut *nested).cast(),
        retain: None,
        release: None,
        copyDescription: None,
    };
    // SAFETY: the context is copied; `nested` lives until after the timer's one firing.
    unsafe {
        let timer = CFRunLoopTimerCreate(
            kCFAllocatorDefault,
            CFAbsoluteTimeGetCurrent(),
            0.0,
            0,
            0,
            nest,
            &mut context,
        );
        CFRunLoopAddTimer(CFRunLoopGetCurrent(), timer, kCFRunLoopDefaultMode);
    }
    let deadline = Instant::now() + LONG;
    while std::hint::black_box(&nested.was_pending).is_none() {
        assert!(Instant::now() < deadline, "the timer did not fire");
        turn(default_mode(), Duration::from_millis(10));
    }
    assert_eq!(nested.was_pending, Some(true));
    let mut closing = nested.closing.take().expect("made");
    drive(&mut closing).expect("done at the loop's top");
}

/// Runs this program as the app of a trial, which ends in the way `QUITTING` names.
fn quitting(how: &str) -> ! {
    let main = objc2::MainThreadMarker::new().expect("the main thread");
    let app = NSApplication::sharedApplication(main);
    let server = server();
    let (client, controller, mut processor) = playing(&server);
    // A load is on its way as the app ends.
    let loading = load_in_app(&server.connector(), delay(), &host(), Timeouts::new());
    render(&mut processor).expect("a block");
    println!("{PLAYING}");
    match how {
        "terminate" => {
            app.terminate(None);
            unreachable!("the application terminated")
        }
        _ => {
            // As when `main` returns: what is on the stack is dropped, and the rest never is.
            drop((client, loading, controller, processor));
            drop(server);
            std::process::exit(0)
        }
    }
}

pub(crate) fn run_as_child() {
    if let Ok(how) = std::env::var(QUITTING) {
        quitting(&how);
    }
}

fn the_app_ends(how: &str) {
    let mut child = Command::new(std::env::current_exe().expect("this program"))
        .env(QUITTING, how)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("starts");
    let deadline = Instant::now() + LONG;
    let status = loop {
        if let Some(status) = child.try_wait().expect("waits") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("the app did not end");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut said = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take().expect("piped"), &mut said)
        .expect("reads");
    assert!(said.contains(PLAYING), "it ended early: {said}");
    assert!(status.success(), "{status}");
}

pub(crate) fn trials() -> Vec<Trial> {
    macro_rules! trials {
        ($($test:ident),* $(,)?) => {
            vec![$(Trial::test(stringify!($test), || {
                objc2::rc::autoreleasepool(|_| $test());
                Ok(())
            })),*]
        };
    }
    let mut trials = trials![
        a_unit_loads_renders_saves_and_closes,
        no_wait_blocks_while_the_server_is_there,
        what_is_not_an_audio_unit_and_an_editor_are_unsupported,
        a_dropped_server_ends_its_connections_and_another_follows,
        a_killed_connection_ends_and_the_others_go_on,
        a_load_answers_in_the_modal_and_tracking_modes,
        a_close_waits_while_the_loop_is_nested,
    ];
    for how in ["terminate", "return"] {
        trials.push(Trial::test(
            format!("the_app_ends_by_{how}_with_a_unit_playing"),
            move || {
                the_app_ends(how);
                Ok(())
            },
        ));
    }
    trials
}
