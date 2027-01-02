mod editors;

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::future::Future;
use std::pin::Pin;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError, mpsc};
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
use tutti_ipc_channel::channel;
use tutti_plugin_client::tutti_buffers::{ChannelCount, MaxBlock, Planes, PlanesMut};
use tutti_plugin_client::tutti_plugin_db::{AuId, PluginId};
use tutti_plugin_client::tutti_units::{SampleRate, Samples};
use tutti_plugin_client::{
    Capacity, Close, Controller, Error, ErrorKind, ExitCause, Front, Host, InAppConnector, Layout,
    Loaded, Offer, Output, Process, Processor, Progress, Reply, Server, Setup, StatePurpose,
    Timeouts, TryWaitError, load_in_app,
};
use tutti_plugin_server::{InAppServer, MainThreadMarker, set_in_app_open_limit};
use tutti_plugin_types::InstanceId;
use tutti_plugin_wire::{Ask, MAX_MESSAGE, Message, Unnumbered, ara};

/// Longer than anything here takes, so that a trial that would hang fails.
const LONG: Duration = Duration::from_secs(60);
const FRAMES: usize = 256;
/// Set for the program that is the app of a trial of its end.
const QUITTING: &str = "TUTTI_IN_APP_QUITS_BY";
/// What that app prints once its unit plays, followed by the processes of Apple's that came to
/// host it.
const PLAYING: &str = "the unit plays, hosted by:";
/// What it prints once the drop of its server has ended its connection.
const CUT: &str = "the dropped server has ended the connection";

/// The trial that runs, for what says that it failed.
static TRIAL: Mutex<&str> = Mutex::new("");

pub(super) fn name_trial(name: &'static str) {
    *TRIAL.lock().unwrap_or_else(PoisonError::into_inner) = name;
}

/// Says with every panic which trial it was in, on the line that says `panicked`.
pub(crate) fn say_which_trial_panics() {
    let as_before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        let trial = *TRIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let message = panic
            .payload_as_str()
            .unwrap_or("(no words)")
            .replace('\n', " | ");
        let at = panic.location().map(ToString::to_string);
        eprintln!("TRIAL {trial} panicked at {at:?}: {message}");
        as_before(panic);
    }));
}

/// The processes in which Apple hosts Audio Units.
fn hosting_processes() -> BTreeSet<u32> {
    let found = Command::new("pgrep")
        .args(["-f", "AUHosting"])
        .output()
        .expect("pgrep runs");
    String::from_utf8_lossy(&found.stdout)
        .split_whitespace()
        .filter_map(|id| id.parse().ok())
        .collect()
}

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

/// Runs the app's loop in `mode` until `reply` is answered; past `LONG` it says which call.
#[track_caller]
fn drive_in<T, E: std::fmt::Debug>(reply: &mut Reply<T, E>, mode: &NSRunLoopMode) -> Result<T, E> {
    let call = std::panic::Location::caller();
    let began = Instant::now();
    let mut turns = 0u64;
    loop {
        let answer = match reply.try_wait() {
            Ok(value) => Ok(value),
            Err(TryWaitError::Failed(error)) => Err(error),
            Err(TryWaitError::Pending) => {
                assert!(
                    began.elapsed() < LONG,
                    "no answer in time to the call at {call}, after {turns} turns of the loop"
                );
                turn(mode, Duration::from_millis(10));
                turns += 1;
                continue;
            }
        };
        return answer;
    }
}

#[track_caller]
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

fn load(connector: &InAppConnector) -> Loaded {
    let mut loading = load_in_app(connector, delay(), &host(), Timeouts::new());
    drive(&mut loading).expect("the delay loads")
}

/// A server with one delay, playing.
fn playing(connector: &InAppConnector) -> (Server, Controller, Processor<f32>) {
    let loaded = load(connector);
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
    let (client, mut controller, mut processor) = playing(&server.connector());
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

fn what_is_not_an_audio_unit_is_unsupported() {
    let server = server();
    let mut loading = load_in_app(&server.connector(), "Synth.clap", &host(), Timeouts::new());
    let error = drive(&mut loading).expect_err("a CLAP plugin");
    assert_eq!(error.kind(), ErrorKind::Unsupported);
}

fn a_dropped_server_ends_its_connections_and_another_follows() {
    let first = server();
    let (client, controller, mut processor) = playing(&first.connector());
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
    load(&second.connector());
    drop(controller);
}

fn a_killed_connection_ends_and_the_others_go_on() {
    let server = server();
    let (killed, _controller, mut processor) = playing(&server.connector());
    let (_kept, _other_controller, mut other) = playing(&server.connector());
    killed.kill();
    assert_eq!(render(&mut processor), Err(ErrorKind::Gone));
    let exit = drive(&mut killed.ended()).expect("it ends");
    assert_eq!(exit.cause(), ExitCause::Killed);
    render(&mut other).expect("the other plays on");
}

/// Stands between a client and the server: passes each one's messages to the other, and keeps the
/// server's end of a connection from the client, which so never ends its side because of it.
struct Between {
    server: InAppConnector,
    /// Whether the client's end of its side is passed on to the server.
    passes_the_clients_end_on: bool,
    is_closed_by_server: Arc<AtomicBool>,
}

impl Front for Between {
    fn accept(&self, client: Offer) -> Result<(), Error> {
        let (mut to_server, mut from_server, end) = channel(MAX_MESSAGE).expect("a channel");
        // The server says to the client's own record what it has taken.
        self.server.front().accept(Offer {
            end,
            progress: client.progress,
        })?;
        let (mut to_client, mut from_client) = client.end.open(MAX_MESSAGE).expect("opens");
        let passes_the_end_on = self.passes_the_clients_end_on;
        std::thread::spawn(move || {
            let mut message = Vec::new();
            while let Ok(handles) = from_client.recv(&mut message) {
                if to_server.send_with_handles(&message, &handles).is_err() {
                    break;
                }
            }
            if !passes_the_end_on {
                std::mem::forget(to_server);
            }
        });
        let is_closed = Arc::clone(&self.is_closed_by_server);
        std::thread::spawn(move || {
            let mut message = Vec::new();
            while from_server.recv(&mut message).is_ok() {
                if to_client.send(&message).is_err() {
                    break;
                }
            }
            is_closed.store(true, Ordering::Release);
            std::mem::forget(to_client);
        });
        Ok(())
    }
}

/// A way to `server` through a [`Between`], and whether the server has closed a connection.
fn between(
    server: &InAppServer,
    passes_the_clients_end_on: bool,
) -> (InAppConnector, Arc<AtomicBool>) {
    let is_closed_by_server = Arc::new(AtomicBool::new(false));
    let between = Between {
        server: server.connector(),
        passes_the_clients_end_on,
        is_closed_by_server: Arc::clone(&is_closed_by_server),
    };
    (InAppConnector::new(Arc::new(between)), is_closed_by_server)
}

/// Turns the loop until `is_done`.
#[track_caller]
fn turn_until(what: &str, mut is_done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONG;
    while !is_done() {
        let from = std::panic::Location::caller();
        assert!(Instant::now() < deadline, "not in time at {from}: {what}");
        turn(default_mode(), Duration::from_millis(10));
    }
}

/// A unit the system can only load in this process is not kept: no unit's sound code runs in it.
fn a_unit_that_loads_in_this_process_is_refused() {
    tutti_shared_plugin::register_au();
    let server = server();
    let unit = PluginId::Au(AuId {
        kind: *b"aumf",
        subtype: *b"shrd",
        manufacturer: *b"Ttti",
    });
    let mut loading = load_in_app(&server.connector(), unit, &host(), Timeouts::new());
    let error = drive(&mut loading).expect_err("in this process");
    assert_eq!(error.kind(), ErrorKind::LoadedInProcess);
}

/// The server has each audio thread stop itself: this client's side of the exchange stays.
fn a_dropped_server_stops_the_audio_thread_of_a_client_that_ends_nothing() {
    let first = server();
    let (through, is_closed) = between(&first, false);
    let (_client, _controller, _processor) = playing(&through);
    drop(first);
    turn_until("the connection is closed", || {
        is_closed.load(Ordering::Acquire)
    });
    // No other is made while this one has a thread still to stop.
    let _second = server();
}

/// The server's side of a connection whose client killed it ends too.
fn a_killed_connection_is_ended_by_the_server_too() {
    let server = server();
    let (through, is_closed) = between(&server, true);
    let (killed, _controller, _processor) = playing(&through);
    killed.kill();
    turn_until("the server closes its side", || {
        is_closed.load(Ordering::Acquire)
    });
}

/// No client of this crate's asks ARA of a server without it, so one by hand does.
fn ara_requests_are_unsupported() {
    let server = server();
    let (mut sender, mut receiver, end) = channel(MAX_MESSAGE).expect("a channel");
    server
        .connector()
        .front()
        .accept(Offer {
            end,
            progress: Progress::default(),
        })
        .expect("taken");
    let (messages, received) = mpsc::channel();
    std::thread::spawn(move || {
        let mut message = Vec::new();
        while receiver.recv(&mut message).is_ok() && messages.send(message.clone()).is_ok() {}
    });
    let next = || {
        let mut message = None;
        turn_until("a message of the server's", || {
            message = received.try_recv().ok();
            message.is_some()
        });
        message.expect("received")
    };
    let _hello = next();
    let asks = [Ask::Ara(ara::Ask::Factory {
        factory: InstanceId(2),
    })];
    for (call, ask) in (1..).zip(&asks) {
        let request = Unnumbered::new(InstanceId(1), ask).expect("encodes");
        sender.send(&request.number(call)).expect("sends");
        let answer = next();
        let message: Message = tutti_plugin_wire::decode(&answer).expect("a message");
        let Message::Answer {
            call: answered,
            answer: Err(error),
            ..
        } = message
        else {
            panic!("{}: not refused", ask.name());
        };
        assert_eq!(answered, call);
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{}", ask.name());
    }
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
        load(&nested.server.connector());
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
    let (_client, controller, processor) = playing(&server.connector());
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
    let before = hosting_processes();
    let server = server();
    let (client, controller, mut processor) = playing(&server.connector());
    let ids: Vec<_> = hosting_processes()
        .difference(&before)
        .map(u32::to_string)
        .collect();
    // A load is on its way as the app ends.
    let loading = load_in_app(&server.connector(), delay(), &host(), Timeouts::new());
    render(&mut processor).expect("a block");
    println!("{PLAYING} {}", ids.join(" "));
    match how {
        "terminate" => {
            app.terminate(None);
            unreachable!("the application terminated")
        }
        _ => {
            // As when `main` returns: what is on the stack is dropped, and no loop turns again.
            let connector = server.connector();
            drop(server);
            let deadline = Instant::now() + LONG / 6;
            while render(&mut processor).is_ok() {
                assert!(Instant::now() < deadline, "the drop ended nothing");
                std::thread::sleep(Duration::from_millis(10));
            }
            let refused = Server::connect(&connector, Timeouts::new()).wait();
            assert_eq!(refused.expect_err("no server").kind(), ErrorKind::Gone);
            println!("{CUT}");
            drop((client, loading, controller, processor));
            std::process::exit(0)
        }
    }
}

pub(crate) fn run_as_child() {
    if let Ok(how) = std::env::var(QUITTING) {
        quitting(&how);
    }
    if let Ok(count) = std::env::var(editors::OPENER) {
        editors::open_as_child(&count);
    }
    if std::env::var_os(editors::NO_APPLICATION).is_some() {
        editors::open_without_an_application();
    }
}

/// Runs this program again with `variable` set to `value`, and gives what it said once it has
/// ended, well.
fn run_again(variable: &str, value: &str) -> String {
    let mut child = Command::new(std::env::current_exe().expect("this program"))
        .env(variable, value)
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
    assert!(status.success(), "{status}: {said}");
    said
}

fn the_app_ends(how: &str) {
    let deadline = Instant::now() + LONG;
    let said = run_again(QUITTING, how);
    let hosts: BTreeSet<u32> = said
        .lines()
        .find_map(|line| line.strip_prefix(PLAYING))
        .unwrap_or_else(|| panic!("it ended early: {said}"))
        .split_whitespace()
        .map(|id| id.parse().expect("an id"))
        .collect();
    assert!(!hosts.is_empty(), "no process of Apple's hosted the unit");
    assert!(how == "terminate" || said.contains(CUT), "{said}");
    while !hosts.is_disjoint(&hosting_processes()) {
        assert!(
            Instant::now() < deadline,
            "Apple's process outlives the app"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub(crate) fn trials() -> Vec<Trial> {
    macro_rules! trials {
        ($($test:ident),* $(,)?) => {
            vec![$(Trial::test(stringify!($test), || {
                name_trial(stringify!($test));
                objc2::rc::autoreleasepool(|_| $test());
                Ok(())
            })),*]
        };
    }
    let mut trials = trials![
        a_unit_loads_renders_saves_and_closes,
        no_wait_blocks_while_the_server_is_there,
        what_is_not_an_audio_unit_is_unsupported,
        a_dropped_server_ends_its_connections_and_another_follows,
        a_killed_connection_ends_and_the_others_go_on,
        a_killed_connection_is_ended_by_the_server_too,
        a_dropped_server_stops_the_audio_thread_of_a_client_that_ends_nothing,
        a_unit_that_loads_in_this_process_is_refused,
        ara_requests_are_unsupported,
        a_load_answers_in_the_modal_and_tracking_modes,
        a_close_waits_while_the_loop_is_nested,
    ];
    for how in ["terminate", "return"] {
        trials.push(Trial::test(
            format!("the_app_ends_by_{how}_with_a_unit_playing"),
            move || {
                name_trial(how);
                the_app_ends(how);
                Ok(())
            },
        ));
    }
    trials.extend(editors::trials());
    trials
}
